use std::{
    ffi::{CStr, OsStr},
    fs::File,
    io,
    os::{
        fd::{FromRawFd, IntoRawFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path},
    sync::atomic::{AtomicBool, Ordering},
};

use super::{Area, Candidate, Directory};
use crate::{
    kimi::{
        SyncError,
        wire_file::unix::{DIRECTORY, generation_key, open_at},
    },
    sync::{Failure, reason},
};

struct Entries(*mut libc::DIR);
impl Drop for Entries {
    fn drop(&mut self) {
        // fdopendir takes ownership of its descriptor on success.
        unsafe {
            libc::closedir(self.0);
        }
    }
}

fn names(dir: &File, mut visit: impl FnMut(&OsStr) -> io::Result<()>) -> io::Result<()> {
    let fd = dir.try_clone()?.into_raw_fd();
    // The duplicate belongs to the directory stream or is reclaimed on failure.
    let raw = unsafe { libc::fdopendir(fd) };
    if raw.is_null() {
        let error = io::Error::last_os_error();
        drop(unsafe { File::from_raw_fd(fd) });
        return Err(error);
    }
    let entries = Entries(raw);
    loop {
        // A null entry means EOF only if readdir left this thread's errno clear.
        let (entry, error) = unsafe {
            #[cfg(target_os = "macos")]
            let errno = libc::__error();
            #[cfg(target_os = "linux")]
            let errno = libc::__errno_location();
            *errno = 0;
            (libc::readdir(entries.0), *errno)
        };
        if entry.is_null() {
            return if error == 0 {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(error))
            };
        }
        // The name is NUL-terminated and valid until the next read on this stream.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if !matches!(name, b"." | b"..") {
            visit(OsStr::from_bytes(name))?;
        }
    }
}

fn directory(relative: &Path) -> io::Result<File> {
    let mut dir = File::open("/")?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        dir = open_at(&dir, name, DIRECTORY)?;
    }
    Ok(dir)
}

/// Pin a selected client home with the same no-follow traversal as enumeration.
pub(crate) fn open_home(path: &Path) -> Result<File, Failure> {
    let relative = path
        .strip_prefix("/")
        .map_err(|_| Failure::InvalidSelection)?;
    directory(relative).map_err(failure)
}

fn label(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn non_sensitive_label(name: &str) -> bool {
    label(name)
        && !["auth", "config", "credentials", "keys", "secrets", "tokens"]
            .iter()
            .any(|blocked| name.eq_ignore_ascii_case(blocked))
}

#[derive(Clone, Copy)]
enum Layout {
    Workspace,
    Session,
    Agents,
    Agent,
    Wire,
    Year,
    Month(i32),
    Day(i32, u32),
    Rollouts,
    Conversation,
    SystemGenerated,
    Logs,
    Transcript,
    File,
}

fn number(name: &str, width: usize) -> Option<u32> {
    if name.len() == width && name.bytes().all(|b| b.is_ascii_digit()) {
        name.parse().ok()
    } else {
        None
    }
}
impl Layout {
    fn child(self, name: &str) -> Option<Self> {
        match self {
            Self::Workspace if name.strip_prefix("wm_").is_some_and(label) => Some(Self::Session),
            Self::Session if name.strip_prefix("session_").is_some_and(label) => Some(Self::Agents),
            Self::Agents if name == "agents" => Some(Self::Agent),
            Self::Agent if non_sensitive_label(name) => Some(Self::Wire),
            Self::Wire if name == "wire.jsonl" => Some(Self::File),
            Self::Year => number(name, 4)
                .filter(|&n| n != 0)
                .map(|y| Self::Month(y as i32)),
            Self::Month(y) => number(name, 2)
                .filter(|m| (1..=12).contains(m))
                .map(|m| Self::Day(y, m)),
            Self::Day(y, m) => {
                chrono::NaiveDate::from_ymd_opt(y, m, number(name, 2)?).map(|_| Self::Rollouts)
            }
            Self::Rollouts
                if name
                    .strip_prefix("rollout-")
                    .and_then(|n| n.strip_suffix(".jsonl"))
                    .is_some_and(label) =>
            {
                Some(Self::File)
            }
            Self::Conversation
                if non_sensitive_label(name) && crate::kimi::valid_identifier(name) =>
            {
                Some(Self::SystemGenerated)
            }
            Self::SystemGenerated if name == ".system_generated" => Some(Self::Logs),
            Self::Logs if name == "logs" => Some(Self::Transcript),
            Self::Transcript if name == "transcript.jsonl" => Some(Self::File),
            _ => None,
        }
    }
}

fn failure(err: io::Error) -> Failure {
    reason(SyncError::Input(err))
}

struct Walk<'a> {
    area: Area,
    files: &'a mut Vec<Candidate>,
    issues: Vec<Failure>,
    remaining: usize,
    snapshot: Option<(Option<chrono::NaiveDate>, &'a AtomicBool)>,
}

impl Walk<'_> {
    fn visit(&mut self, dir: &File, relative: &Path, layout: Layout) -> io::Result<()> {
        names(dir, |name| {
            if self
                .snapshot
                .is_some_and(|(_, cancel)| cancel.load(Ordering::Acquire))
            {
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.remaining = self
                .remaining
                .checked_sub(1)
                .ok_or(io::ErrorKind::FileTooLarge)?;
            let Some(child) = name.to_str().and_then(|n| layout.child(n)) else {
                return Ok(());
            };
            if matches!(self.snapshot, Some((Some(_), _)))
                && matches!(layout, Layout::Agent)
                && name != "main"
            {
                return Ok(());
            }
            if let Some((Some(cutoff), _)) = self.snapshot {
                // Recent rollouts are excluded only in the diagnostic sample.
                match layout {
                    Layout::Day(year, month)
                        if name
                            .to_str()
                            .and_then(|day| number(day, 2))
                            .and_then(|day| chrono::NaiveDate::from_ymd_opt(year, month, day))
                            .is_none_or(|day| day >= cutoff) =>
                    {
                        return Ok(());
                    }
                    Layout::Rollouts if !super::snapshot::past_rollout(name, cutoff) => {
                        return Ok(());
                    }
                    _ => {}
                }
            }
            let path = relative.join(name);
            let result = match child {
                Layout::File => self.file(dir, name, &path),
                _ => open_at(dir, name, DIRECTORY).and_then(|next| self.visit(&next, &path, child)),
            };
            match result {
                Err(err)
                    if err.kind() == io::ErrorKind::FileTooLarge
                        || (self.snapshot.is_some()
                            && err.kind() == io::ErrorKind::Interrupted) =>
                {
                    return Err(err);
                }
                Err(err) => self.issues.push(failure(err)),
                Ok(()) => (),
            }
            Ok(())
        })
    }

    fn file(&mut self, dir: &File, name: &OsStr, path: &Path) -> io::Result<()> {
        let metadata = crate::kimi::wire_file::unix::open_discovered(dir, name)?.metadata()?;
        let stream = generation_key(&metadata);
        self.files.push(Candidate {
            area: self.area,
            relative: path.to_owned(),
            stream,
            horizon: metadata.len(),
        });
        Ok(())
    }
}

pub(super) fn enumerate(
    home: &Path,
    area: Area,
    files: &mut Vec<Candidate>,
    limit: usize,
) -> Directory {
    enumerate_filtered(home, area, files, limit, None)
}

pub(super) fn enumerate_filtered(
    home: &Path,
    area: Area,
    files: &mut Vec<Candidate>,
    limit: usize,
    snapshot: Option<(Option<chrono::NaiveDate>, &AtomicBool)>,
) -> Directory {
    let Ok(root) = home.strip_prefix("/") else {
        return Directory::Unavailable(Failure::InvalidSelection);
    };
    let (branch, layout) = match area {
        Area::Kimi => ("sessions", Layout::Workspace),
        Area::Sessions => ("sessions", Layout::Year),
        Area::Archive => ("archived_sessions", Layout::Rollouts),
        Area::AntigravityApp | Area::AntigravityIde => {
            // A caller may supply an isolated fixture root. A known client
            // directory, however, must never be re-labelled as another client.
            let other = if area == Area::AntigravityApp {
                "antigravity-ide"
            } else {
                "antigravity"
            };
            if root.file_name().is_none_or(|name| {
                name.eq_ignore_ascii_case(OsStr::new("antigravity-cli"))
                    || name.eq_ignore_ascii_case(OsStr::new(other))
            }) {
                return Directory::Unavailable(Failure::InvalidSelection);
            }
            ("brain", Layout::Conversation)
        }
    };
    let relative = root.join(branch);
    let dir = match directory(&relative) {
        Ok(dir) => dir,
        Err(err) => return Directory::Unavailable(failure(err)),
    };
    let start = files.len();
    let mut walk = Walk {
        area,
        files,
        issues: vec![],
        remaining: limit,
        snapshot,
    };
    if let Err(error) = walk.visit(&dir, &relative, layout) {
        walk.files.truncate(start);
        return Directory::Unavailable(failure(error));
    }
    walk.files[start..].sort_by(|a, b| a.relative.cmp(&b.relative));
    Directory::Read {
        candidates: walk.files.len() - start,
        issues: walk.issues,
    }
}
