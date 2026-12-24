//! The native dashboard's disposable, already projected metering cache.
//! Only fixed names in the app's private cache directory are accessible.
use super::{Client, unchanged};
use crate::kimi::wire_file::unix::{DIRECTORY, open_at, open_discovered};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, OsStr},
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{FileExt, MetadataExt},
        },
    },
    path::{Component, Path},
};

const ROOT: [&CStr; 4] = [
    c"Library",
    c"Caches",
    c"io.github.john1010cmd.agentusagemonitor.candidate",
    c"History",
];
pub(super) const CAP: usize = 24 * 1024 * 1024;
const FORMAT: &[u8; 8] = b"AUMC\0\0\0\x01";
const HEADER: usize = FORMAT.len() + 32;

fn names(client: Client) -> Option<[&'static CStr; 2]> {
    Some(match client {
        Client::Codex => [c"codex.cache", c"codex.pending"],
        Client::AntigravityApp => [c"antigravity-app.cache", c"antigravity-app.pending"],
        Client::Kimi => [c"kimi.cache", c"kimi.pending"],
        Client::AntigravityIde => return None,
    })
}

fn require(condition: bool) -> io::Result<()> {
    condition
        .then_some(())
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

fn root(home: &Path, create: bool) -> io::Result<Option<File>> {
    let mut dir = File::open("/")?;
    require(home.is_absolute() && home.parent().is_some())?;
    for part in home.components().skip(1) {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        dir = open_at(&dir, name, DIRECTORY)?;
    }
    // SAFETY: process identity query takes no arguments.
    let me = unsafe { libc::geteuid() };
    require(dir.metadata()?.uid() == me)?;
    for part in ROOT {
        let name = OsStr::from_bytes(part.to_bytes());
        dir = match open_at(&dir, name, DIRECTORY) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                // SAFETY: the live parent and single component are pinned.
                if unsafe { libc::mkdirat(dir.as_raw_fd(), part.as_ptr(), 0o700) } != 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error);
                    }
                }
                open_at(&dir, name, DIRECTORY)?
            }
            Err(e) => return Err(e),
        };
        let meta = dir.metadata()?;
        require(meta.uid() == me && meta.mode() & 0o022 == 0)?;
        if part == c"History" {
            require(meta.mode() & 0o7777 == 0o700)?;
        }
    }
    Ok(Some(dir))
}

fn verify(home: &Path, dir: &File) -> io::Result<()> {
    let now = root(home, false)?
        .ok_or(io::ErrorKind::NotFound)?
        .metadata()?;
    let pinned = dir.metadata()?;
    require((now.dev(), now.ino()) == (pinned.dev(), pinned.ino()))
}

fn locked(home: &Path, create: bool) -> io::Result<Option<File>> {
    let Some(dir) = root(home, create)? else {
        return Ok(None);
    };
    // Serialize publishers (including separate app instances) and cleanup.
    // Readers can see either complete generation without acquiring this lock.
    // SAFETY: the lock belongs to the open directory and drops with it.
    if unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    verify(home, &dir)?;
    Ok(Some(dir))
}

fn existing(dir: &File, name: &CStr) -> io::Result<Option<File>> {
    // open_discovered rejects links and special files before opening, then
    // checks that the descriptor still corresponds to that single-link file.
    match open_discovered(dir, OsStr::from_bytes(name.to_bytes())) {
        Ok(file) => {
            let meta = file.metadata()?;
            // SAFETY: process identity query takes no arguments.
            require(meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o7777 == 0o600)?;
            Ok(Some(file))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn matches_file(dir: &File, name: &CStr, file: &File) -> io::Result<()> {
    let named = existing(dir, name)?.ok_or(io::ErrorKind::NotFound)?;
    require(unchanged(&file.metadata()?, &named.metadata()?))
}

// A private-looking file with a coinciding name is not proof of ownership.
// Keep the magic stable across schema upgrades so old versions can be cleared.
fn owned(dir: &File, name: &CStr) -> io::Result<Option<File>> {
    let file = existing(dir, name)?;
    if let Some(file) = &file {
        let mut magic = [0; 4];
        file.read_exact_at(&mut magic, 0)?;
        require(magic == FORMAT[..4])?;
    }
    Ok(file)
}

fn unlink(dir: &File, name: &CStr, file: &File) -> io::Result<()> {
    matches_file(dir, name, file)?;
    // SAFETY: name is a fixed file component inside the locked directory.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn checksum(name: &CStr, payload: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(FORMAT)
        .chain_update(name.to_bytes_with_nul())
        .chain_update(payload)
        .finalize()
        .into()
}

pub(super) fn load(home: &Path, client: Client) -> Option<Vec<u8>> {
    let [name, _] = names(client)?;
    let dir = root(home, false).ok()??;
    let mut file = existing(&dir, name).ok()??;
    let meta = file.metadata().ok()?;
    let size = usize::try_from(meta.len()).ok()?.checked_sub(HEADER)?;
    if size == 0 || size > CAP {
        return None;
    }
    let mut header = [0; HEADER];
    file.read_exact(&mut header).ok()?;
    if !header.starts_with(FORMAT) {
        return None;
    }
    let mut payload = vec![0; size];
    file.read_exact(&mut payload).ok()?;
    if header[FORMAT.len()..] != checksum(name, &payload)
        || !unchanged(&meta, &file.metadata().ok()?)
    {
        return None;
    }
    matches_file(&dir, name, &file).ok()?;
    verify(home, &dir).ok()?;
    Some(payload)
}

// Keep the original directory and any previous publication pinned. An old
// scan must not overwrite a newer instance's publication or undo a clear.
pub(super) struct Guard {
    root: File,
    previous: Option<File>,
    client: Client,
}

impl Guard {
    pub(super) fn has_previous(&self) -> bool {
        self.previous.is_some()
    }
}

pub(super) fn begin(home: &Path, client: Client) -> Option<Guard> {
    let [name, _] = names(client)?;
    let dir = root(home, true).ok()??;
    let previous = owned(&dir, name).ok()?;
    Some(Guard {
        root: dir,
        previous,
        client,
    })
}

fn publish(home: &Path, guard: &Guard, bytes: &[u8]) -> io::Result<()> {
    let [name, temp] = names(guard.client).ok_or(io::ErrorKind::InvalidInput)?;
    require(!bytes.is_empty() && bytes.len() <= CAP)?;
    let hash = checksum(name, bytes);
    let dir = locked(home, false)?.ok_or(io::ErrorKind::NotFound)?;
    verify(home, &guard.root)?;
    let prior = &guard.previous;
    if let Some(old) = prior {
        matches_file(&dir, name, old)?;
    } else {
        require(existing(&dir, name)?.is_none())?;
    }
    // The fixed pending name also permits cleanup after an interrupted write.
    if let Some(interrupted) = owned(&dir, temp)? {
        unlink(&dir, temp, &interrupted)?;
    }
    let fd = dir.as_raw_fd();
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: exclusive creation with a single, fixed, NUL-terminated name.
    let raw = unsafe { libc::openat(fd, temp.as_ptr(), flags, 0o600 as libc::c_int) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor, now exclusively owned by file.
    let mut file = unsafe { File::from_raw_fd(raw) };
    let mut replace = || {
        file.write_all(FORMAT)?;
        file.write_all(&hash)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        matches_file(&dir, temp, &file)?;
        if let Some(old) = prior {
            matches_file(&dir, name, old)?;
        } else {
            require(existing(&dir, name)?.is_none())?;
        }
        verify(home, &dir)?;
        // SAFETY: both file components refer to the same private directory.
        if unsafe { libc::renameat(fd, temp.as_ptr(), fd, name.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    };
    if let Err(error) = replace() {
        let _ = unlink(&dir, temp, &file);
        return Err(error);
    }
    dir.sync_all()
}

pub(super) fn save_current(home: &Path, guard: &Guard, bytes: &[u8]) -> bool {
    publish(home, guard, bytes).is_ok()
}

#[cfg(test)]
pub(super) fn save(home: &Path, client: Client, bytes: &[u8]) -> bool {
    (1..=CAP).contains(&bytes.len())
        && begin(home, client).is_some_and(|guard| save_current(home, &guard, bytes))
}

fn purge(home: &Path) -> io::Result<()> {
    let Some(dir) = locked(home, false)? else {
        return Ok(());
    };
    let mut files = Vec::new();
    for client in [Client::Codex, Client::AntigravityApp, Client::Kimi] {
        for name in names(client).unwrap() {
            if let Some(file) = owned(&dir, name)? {
                files.push((name, file));
            }
        }
    }
    verify(home, &dir)?;
    for (name, file) in files {
        unlink(&dir, name, &file)?;
    }
    dir.sync_all()?;
    let parent = open_at(&dir, OsStr::new(".."), DIRECTORY)?;
    verify(home, &dir)?;
    // Retire the directory identity, including for writers that started with
    // a cache miss. Do not remove any unrelated files in this directory.
    // SAFETY: the parent is pinned, the leaf is constant, only an empty
    // directory can be removed, and no links are followed.
    let result =
        unsafe { libc::unlinkat(parent.as_raw_fd(), c"History".as_ptr(), libc::AT_REMOVEDIR) };
    if result != 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::DirectoryNotEmpty {
            return Err(e);
        }
    }
    Ok(())
}

pub(super) fn clear(home: &Path) -> bool {
    purge(home).is_ok()
}

#[cfg(test)]
mod tests;
