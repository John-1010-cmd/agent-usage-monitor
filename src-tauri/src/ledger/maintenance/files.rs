//! Only fixed filenames below an explicitly selected, private directory.
use super::{Error, Result};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, CString},
    fs::{File, Metadata},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path},
};

pub(crate) const DATABASE: &CStr = c"usage.sqlite3";
pub(crate) const PRICES: &CStr = c"model-pricing.json";
pub(super) const MANIFEST: &CStr = c"manifest.json";
const SIDECARS: [&CStr; 3] = [
    c"usage.sqlite3-wal",
    c"usage.sqlite3-shm",
    c"usage.sqlite3-journal",
];

fn open(parent: &File, name: &CStr, flags: i32) -> io::Result<File> {
    // SAFETY: the parent lives through openat and the returned fd is owned once.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0o600 as libc::c_int,
        )
    };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn private(meta: &Metadata) -> bool {
    // SAFETY: geteuid has no arguments or preconditions.
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0
}

fn directory(root: &Path) -> Result<File> {
    if !root.is_absolute() {
        return Err(Error::UnsafePath);
    }
    let mut dir = File::open("/")?;
    for part in root.components() {
        match part {
            Component::RootDir => continue,
            Component::Normal(name) => {
                let name = CString::new(name.as_bytes()).map_err(|_| Error::UnsafePath)?;
                dir = open(&dir, &name, libc::O_RDONLY | libc::O_DIRECTORY)
                    .map_err(|_| Error::UnsafePath)?;
            }
            _ => return Err(Error::UnsafePath),
        }
    }
    if !private(&dir.metadata()?) {
        return Err(Error::UnsafePath);
    }
    Ok(dir)
}

fn identity(meta: &Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

pub(crate) struct Dir<'a> {
    path: &'a Path,
    dir: File,
}

impl<'a> Dir<'a> {
    pub fn existing(path: &'a Path) -> Result<Self> {
        Ok(Self {
            path,
            dir: directory(path)?,
        })
    }

    pub fn new(path: &'a Path, prefix: &str) -> Result<Self> {
        let parent = directory(path.parent().ok_or(Error::UnsafePath)?)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(Error::UnsafePath)?;
        if !name.starts_with(prefix)
            || name.len() <= prefix.len()
            || !path.as_os_str().as_bytes().ends_with(name.as_bytes())
        {
            return Err(Error::UnsafePath);
        }
        let name = CString::new(name).map_err(|_| Error::UnsafePath)?;
        // SAFETY: the directory descriptor and component are valid throughout.
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let dir = open(&parent, &name, libc::O_RDONLY | libc::O_DIRECTORY)?;
        let result = Self { path, dir };
        result.recheck()?;
        parent.sync_all()?;
        Ok(result)
    }

    pub fn recheck(&self) -> Result<()> {
        if identity(&directory(self.path)?.metadata()?) != identity(&self.dir.metadata()?) {
            return Err(Error::Changed);
        }
        Ok(())
    }

    // Do not close a second fd to the live database: that could release a
    // POSIX record lock held by a SQLite connection in the same process.
    pub fn database(&self, standalone: bool) -> Result<(u64, u64)> {
        self.recheck()?;
        let check = |name: &CStr| -> Result<Option<(u64, u64)>> {
            let path = self
                .path
                .join(name.to_str().map_err(|_| Error::UnsafePath)?);
            match std::fs::symlink_metadata(path) {
                Ok(m) if m.is_file() && private(&m) && m.nlink() == 1 => Ok(Some(identity(&m))),
                Ok(_) => Err(Error::UnsafePath),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            }
        };
        for name in SIDECARS {
            if check(name)?.is_some() && standalone {
                return Err(Error::Changed);
            }
        }
        check(DATABASE)?.ok_or(Error::UnsafePath)
    }

    pub fn db_path(&self) -> std::path::PathBuf {
        self.path.join("usage.sqlite3")
    }

    pub(crate) fn read(&self, name: &CStr) -> Result<File> {
        self.checked_file(name, libc::O_RDONLY)
    }

    fn checked_file(&self, name: &CStr, flags: i32) -> Result<File> {
        let file = open(&self.dir, name, flags)?;
        let meta = file.metadata()?;
        if !meta.is_file() || !private(&meta) || meta.nlink() != 1 {
            return Err(Error::UnsafePath);
        }
        Ok(file)
    }

    pub fn bytes(&self, name: &CStr, limit: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.read(name)?.take(limit + 1).read_to_end(&mut out)?;
        if out.len() as u64 > limit {
            return Err(Error::Corrupt);
        }
        Ok(out)
    }

    pub fn prices(&self) -> Result<Option<Vec<u8>>> {
        match self.bytes(PRICES, 1024 * 1024) {
            Err(Error::Missing) => Ok(None),
            other => other.map(Some),
        }
    }

    pub fn write(&self, name: &CStr, bytes: &[u8]) -> Result<()> {
        let mut output = open(
            &self.dir,
            name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        )?;
        output.write_all(bytes)?;
        output.sync_all()?;
        self.dir.sync_all()?;
        Ok(())
    }

    pub(crate) fn sync(&self) -> Result<()> {
        self.recheck()?;
        self.dir.sync_all()?;
        Ok(())
    }

    /// Publish a fully synced file in the same opened private directory.
    /// Callers hold the exclusive root lock and supply fixed basenames.
    pub(crate) fn replace(&self, temp: &CStr, name: &CStr) -> Result<()> {
        if [temp, name]
            .into_iter()
            .any(|part| part.to_bytes().contains(&b'/'))
        {
            return Err(Error::UnsafePath);
        }
        self.recheck()?;
        let fd = self.dir.as_raw_fd();
        // SAFETY: both names are NUL-terminated and relative to the live fd.
        if unsafe { libc::renameat(fd, temp.as_ptr(), fd, name.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        self.sync()
    }

    pub fn copy_database(&self, dest: &Dir<'_>, expected: u64) -> Result<()> {
        let mut input = self.read(DATABASE)?.take(expected.saturating_add(1));
        let mut output = open(
            &dest.dir,
            DATABASE,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        )?;
        if io::copy(&mut input, &mut output)? != expected {
            return Err(Error::Changed);
        }
        output.sync_all()?;
        Ok(())
    }

    pub fn checksum(&self, sync: bool) -> Result<(u64, String)> {
        let file = self.checked_file(DATABASE, if sync { libc::O_RDWR } else { libc::O_RDONLY })?;
        if sync {
            file.sync_all()?;
        }
        let size = file.metadata()?.len();
        let mut input = file.take(size.saturating_add(1));
        let mut buffer = [0; 32 * 1024];
        let mut hash = Sha256::new();
        loop {
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        if input.limit() != 1 {
            return Err(Error::Changed);
        }
        Ok((size, super::hex(hash.finalize().into())))
    }
}
