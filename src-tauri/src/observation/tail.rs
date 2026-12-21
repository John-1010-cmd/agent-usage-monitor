use super::{Error, Selection, wire_file};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{File, Metadata},
    os::unix::fs::{FileExt, MetadataExt},
    path::{Path, PathBuf},
    time::Instant,
};

const LIMIT: u64 = 2 * 1024 * 1024;

fn selected(path: &Path, selection: Selection) -> Result<File, Error> {
    let root = Path::new("/");
    let relative = path
        .strip_prefix(root)
        .map_err(|_| Error::InvalidSelection)?;
    wire_file::unix::open_file(root, relative, selection).map_err(|_| Error::Unavailable)
}

enum Mode {
    Follow,
    Snapshot,
}

pub(super) struct Tail {
    path: PathBuf,
    snapshot: Option<Metadata>,
    selection: Selection,
    file: File,
    baseline: u64,
    baseline_lf: bool,
    skip_first: bool,
    cursor: usize,
    seen: usize,
    digest: [u8; 32],
}
impl Tail {
    pub(super) fn open_set(
        tool: super::Tool,
        paths: &[&Path],
        version: &str,
    ) -> Result<Vec<Self>, Error> {
        Self::pin(tool, paths, version, Mode::Follow)
    }

    fn pin(
        tool: super::Tool,
        paths: &[&Path],
        version: &str,
        mode: Mode,
    ) -> Result<Vec<Self>, Error> {
        if !(1..=4).contains(&paths.len()) {
            return Err(Error::InvalidSelection);
        }
        let mut identities = BTreeSet::new();
        let mut tails = Vec::with_capacity(paths.len());
        for &path in paths {
            let selection = super::select(tool, path, version)?;
            let file = selected(path, selection)?;
            let meta = file.metadata().map_err(|_| Error::Unavailable)?;
            if !identities.insert((meta.dev(), meta.ino())) {
                return Err(Error::InvalidSelection);
            }
            if meta.len() > LIMIT {
                return Err(Error::TooLarge);
            }
            let (baseline, snapshot) = match mode {
                Mode::Follow => (meta.len(), None),
                Mode::Snapshot => (0, Some(meta)),
            };
            let baseline_lf = Self::delimiter(&file, baseline)?;
            tails.push(Self {
                path: path.into(),
                selection,
                file,
                snapshot,
                baseline,
                baseline_lf,
                skip_first: !baseline_lf,
                cursor: 0,
                seen: 0,
                digest: Sha256::digest([]).into(),
            });
        }
        Ok(tails)
    }

    pub(super) fn pin_snapshots(
        tool: super::Tool,
        paths: &[&Path],
        version: &str,
    ) -> Result<Vec<Self>, Error> {
        Self::pin(tool, paths, version, Mode::Snapshot)
    }

    pub(super) fn snapshot_digest(&self) -> [u8; 32] {
        self.digest
    }

    // Only an explicit second snapshot may reset the content baseline. Keep
    // the original handles open throughout, including while the operator acts.
    pub(super) fn next_snapshot(&mut self, deadline: Instant) -> Result<(), Error> {
        if Instant::now() >= deadline || self.snapshot.is_none() {
            return Err(Error::Changed);
        }
        self.snapshot = Some(self.file.metadata().map_err(|_| Error::Unavailable)?);
        if self.length()? > LIMIT {
            return Err(Error::TooLarge);
        }
        self.seen = 0;
        self.cursor = 0;
        self.digest = Sha256::digest([]).into();
        Ok(())
    }

    pub(super) fn snapshots(
        tails: &mut [Self],
        deadline: Option<Instant>,
        mut emit: impl FnMut(usize, &[u8]) -> Result<(), Error>,
    ) -> Result<Vec<bool>, Error> {
        let check = || {
            if deadline.is_some_and(|end| Instant::now() >= end) {
                Err(Error::Changed)
            } else {
                Ok(0)
            }
        };
        let mut partial = Vec::with_capacity(tails.len());
        for (index, tail) in tails.iter_mut().enumerate() {
            check()?;
            let (pending, _) = tail.poll(check, |line, _| emit(index, line))?;
            partial.push(pending);
        }
        // Recheck every digest (including unfinished bytes) after all callbacks.
        for tail in tails.iter_mut() {
            check()?;
            tail.poll(check, |_, _| Err(Error::Changed))?;
        }
        // Close the window left by hashing later files with a final path check.
        for tail in tails {
            check()?;
            tail.length()?;
        }
        check()?;
        Ok(partial)
    }

    fn delimiter(file: &File, baseline: u64) -> Result<bool, Error> {
        let mut last = [b'\n'];
        if baseline != 0 {
            file.read_exact_at(&mut last, baseline - 1)
                .map_err(|_| Error::Changed)?;
        }
        Ok(last[0] == b'\n')
    }

    fn length(&self) -> Result<u64, Error> {
        let current = selected(&self.path, self.selection)?
            .metadata()
            .map_err(|_| Error::Unavailable)?;
        let pinned = self.file.metadata().map_err(|_| Error::Unavailable)?;
        if current.dev() != pinned.dev() || current.ino() != pinned.ino() || pinned.nlink() != 1 {
            return Err(Error::Changed);
        }
        if let Some(before) = &self.snapshot
            && (before.len() != pinned.len()
                || before.mtime() != pinned.mtime()
                || before.mtime_nsec() != pinned.mtime_nsec()
                || before.ctime() != pinned.ctime()
                || before.ctime_nsec() != pinned.ctime_nsec())
        {
            return Err(Error::Changed);
        }
        Ok(pinned.len())
    }

    pub(super) fn poll(
        &mut self,
        stamp: impl FnOnce() -> Result<u64, Error>,
        mut emit: impl FnMut(&[u8], u64) -> Result<(), Error>,
    ) -> Result<(bool, u64), Error> {
        let end = self.length()?;
        let added = end.checked_sub(self.baseline).ok_or(Error::Changed)?;
        if added < self.seen as u64 {
            return Err(Error::Changed);
        }
        if added > LIMIT {
            return Err(Error::TooLarge);
        }
        let mut bytes = vec![0; added as usize];
        self.file
            .read_exact_at(&mut bytes, self.baseline)
            .map_err(|_| Error::Changed)?;
        let read_ms = stamp()?;
        let mut hash = Sha256::new();
        hash.update(&bytes[..self.seen]);
        if hash.clone().finalize()[..] != self.digest
            || self.length()? < end
            || Self::delimiter(&self.file, self.baseline)? != self.baseline_lf
        {
            return Err(Error::Changed);
        }
        hash.update(&bytes[self.seen..]);
        self.digest = hash.finalize().into();
        self.seen = bytes.len();
        for chunk in bytes[self.cursor..].split_inclusive(|&byte| byte == b'\n') {
            let complete = chunk.strip_suffix(b"\n");
            let line = complete.unwrap_or(chunk);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.len() > wire_file::MAX_LINE_BYTES {
                return Err(Error::TooLarge);
            }
            if complete.is_none() {
                break;
            }
            if self.skip_first {
                self.skip_first = false;
            } else {
                emit(line, read_ms)?;
            }
            self.cursor += chunk.len();
        }
        Ok((self.skip_first || self.cursor < self.seen, read_ms))
    }
}
