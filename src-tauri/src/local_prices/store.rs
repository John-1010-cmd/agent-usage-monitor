use super::{Error, LIMIT};
use std::{
    ffi::{CStr, CString},
    fs::File,
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path},
};

const NAME: &CStr = c"model-pricing.json";
const REFERENCE: &CStr = c"reference-prices.json";
#[cfg(target_os = "macos")]
pub(crate) mod reference;
const PREFERENCES: &CStr = c"preferences.json";

const FLAGS: i32 = libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;

fn open_at(parent: &File, name: &CStr, flags: i32) -> io::Result<File> {
    // SAFETY: name is NUL terminated, parent stays open and the new fd is owned once.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            FLAGS | flags,
            0o600 as libc::c_int,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn directory(path: &Path) -> Result<File, Error> {
    let mut dir = File::open(if path.is_absolute() { "/" } else { "." }).map_err(|_| Error::Io)?;
    for part in path.components() {
        let name = match part {
            Component::Normal(name) => CString::new(name.as_bytes()).map_err(|_| Error::Unsafe)?,
            Component::RootDir | Component::CurDir => continue,
            _ => return Err(Error::Unsafe),
        };
        dir =
            open_at(&dir, &name, libc::O_RDONLY | libc::O_DIRECTORY).map_err(|_| Error::Unsafe)?;
    }
    let info = dir.metadata().map_err(|_| Error::Io)?;
    if path.as_os_str().is_empty()
        || info.mode() & 0o077 != 0
        || info.uid() != unsafe { libc::geteuid() }
    {
        return Err(Error::Unsafe);
    }
    Ok(dir)
}

fn existing(dir: &File, name: &CStr) -> Result<Option<File>, Error> {
    let file = match open_at(dir, name, libc::O_RDONLY) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Err(Error::Unsafe),
        Err(_) => return Err(Error::Io),
    };
    let info = file.metadata().map_err(|_| Error::Io)?;
    if !info.is_file()
        || info.nlink() != 1
        || info.uid() != unsafe { libc::geteuid() }
        || info.mode() & 0o022 != 0
        || ((name == PREFERENCES || name == REFERENCE) && info.mode() & 0o7777 != 0o600)
    {
        return Err(Error::Unsafe);
    }
    Ok(Some(file))
}

pub(crate) fn read(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    let dir = directory(path)?;
    contents(&dir, NAME, LIMIT)
}

fn contents(dir: &File, name: &CStr, limit: u64) -> Result<Option<Vec<u8>>, Error> {
    let Some(file) = existing(dir, name)? else {
        return Ok(None);
    };
    let meta = file.metadata().map_err(|_| Error::Io)?;
    if meta.len() > limit {
        return Err(Error::TooLarge);
    }
    let mut bytes = Vec::new();
    (&file)
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Io)?;
    if bytes.len() as u64 > limit {
        return Err(Error::TooLarge);
    }
    let current = existing(dir, name)?
        .ok_or(Error::Io)?
        .metadata()
        .map_err(|_| Error::Io)?;
    if (
        meta.dev(),
        meta.ino(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.len(),
    ) != (
        current.dev(),
        current.ino(),
        current.ctime(),
        current.ctime_nsec(),
        bytes.len() as u64,
    ) {
        return Err(Error::Io);
    }
    Ok(Some(bytes))
}

pub(super) fn replace(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    write(path, NAME, bytes, None)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn preferences(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    contents(&directory(path)?, PREFERENCES, 1024)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn save_preferences(
    path: &Path,
    bytes: &[u8],
    prior: Option<&[u8]>,
) -> Result<(), Error> {
    write(path, PREFERENCES, bytes, Some(prior))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn save_prices(path: &Path, bytes: &[u8], prior: Option<&[u8]>) -> Result<(), Error> {
    write(path, NAME, bytes, Some(prior))
}

fn write(
    path: &Path,
    name: &CStr,
    bytes: &[u8],
    prior: Option<Option<&[u8]>>,
) -> Result<(), Error> {
    write_at(path, &directory(path)?, name, bytes, prior)
}

// Only compare the pathname with the pinned target. Never substitute a new
// descriptor here: a concurrent rename could put an unlocked directory there.
fn verify_directory(path: &Path, dir: &File) -> Result<(), Error> {
    let pinned = dir.metadata().map_err(|_| Error::Io)?;
    let current = directory(path)?.metadata().map_err(|_| Error::Io)?;
    if (pinned.dev(), pinned.ino()) != (current.dev(), current.ino()) {
        return Err(Error::Unsafe);
    }
    Ok(())
}

fn write_at(
    path: &Path,
    dir: &File,
    name: &CStr,
    bytes: &[u8],
    prior: Option<Option<&[u8]>>,
) -> Result<(), Error> {
    use std::{
        io::Write,
        sync::atomic::{AtomicU64, Ordering},
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    verify_directory(path, dir)?;
    let fd = dir.as_raw_fd();
    let temp = CString::new(format!(
        ".model-pricing-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
    .map_err(|_| Error::Io)?;
    let mut file = open_at(dir, &temp, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)
        .map_err(|_| Error::Io)?;
    let mut publish = || {
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| Error::Io)?;
        if let Some(expected) = prior {
            let limit = if name == PREFERENCES { 1024 } else { LIMIT };
            if contents(dir, name, limit)?.as_deref() != expected {
                return Err(Error::Io);
            }
        } else {
            existing(dir, name)?;
        }
        let meta = file.metadata().map_err(|_| Error::Io)?;
        let named = open_at(dir, &temp, libc::O_RDONLY)
            .and_then(|f| f.metadata())
            .map_err(|_| Error::Io)?;
        if meta.nlink() != 1 || (meta.dev(), meta.ino()) != (named.dev(), named.ino()) {
            return Err(Error::Unsafe);
        }
        verify_directory(path, dir)?;
        // SAFETY: both names are single NUL-terminated components of the same open directory.
        if unsafe { libc::renameat(fd, temp.as_ptr(), fd, name.as_ptr()) } != 0 {
            return Err(Error::Io);
        }
        Ok(())
    };
    let result = publish();
    if result.is_err() {
        if let (Ok(created), Ok(named)) = (
            file.metadata(),
            open_at(dir, &temp, libc::O_RDONLY).and_then(|f| f.metadata()),
        ) && (created.dev(), created.ino()) == (named.dev(), named.ino())
        {
            // SAFETY: remove only our private unpublished temporary file.
            unsafe {
                libc::unlinkat(fd, temp.as_ptr(), 0);
            }
        }
    } else {
        dir.sync_all().map_err(|_| Error::Io)?;
    }
    result
}
