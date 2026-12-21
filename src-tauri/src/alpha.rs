//! Debug-only macOS isolation. None of these paths come from the WebView.
use crate::{
    catalog::{Catalog, CatalogEntry, Layer, Rule},
    dashboard::ReadError,
    ledger::Ledger,
};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

mod antigravity;
pub(crate) mod beta_input;
mod runtime;
pub use runtime::Runtime;

pub struct AlphaHome {
    root: PathBuf,
    _owner: File,
    tmp: File,
}

const UNAVAILABLE: ReadError = ReadError::LedgerUnavailable;

impl AlphaHome {
    pub fn claim(root: &Path, home: &Path, cf_home: &Path, tmp: &Path) -> Result<Self, ReadError> {
        Self::claim_inner(root, home, cf_home, tmp, false).map(|(home, ..)| home)
    }

    /// Keep the directory guard until the desktop exits, even if owner.lock gets replaced.
    pub fn claim_desktop(
        root: &Path,
        home: &Path,
        cf_home: &Path,
        tmp: &Path,
    ) -> Result<(Self, File, File), ReadError> {
        Self::claim_inner(root, home, cf_home, tmp, true)
    }

    fn claim_inner(
        root: &Path,
        home: &Path,
        cf_home: &Path,
        tmp: &Path,
        desktop: bool,
    ) -> Result<(Self, File, File), ReadError> {
        use std::{
            fs::TryLockError,
            os::fd::{AsRawFd, FromRawFd},
        };
        let work = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .ok_or(UNAVAILABLE)?
            .join(".work");
        if root.parent() != Some(&work)
            || !root
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|s| s.strip_prefix("alpha-"))
                .is_some_and(|id| {
                    !id.is_empty()
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                })
            || home != root.join("home")
            || cf_home != home
            || tmp != root.join("tmp")
        {
            return Err(UNAVAILABLE);
        }
        // SAFETY: geteuid has no arguments or preconditions.
        let uid = unsafe { libc::geteuid() };
        let private_dir = |path: &Path| {
            let dir = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
                .open(path)
                .map_err(|_| UNAVAILABLE)?;
            let meta = dir.metadata().map_err(|_| UNAVAILABLE)?;
            if meta.uid() != uid
                || meta.mode() & 0o077 != 0
                || path.canonicalize().map_err(|_| UNAVAILABLE)? != path
            {
                return Err(UNAVAILABLE);
            }
            Ok(dir)
        };
        let guard = private_dir(root)?;
        private_dir(home)?;
        let tmp = private_dir(tmp)?;
        let data = private_dir(&root.join("data"))?;
        let occupied = match guard.try_lock() {
            Ok(()) => false,
            Err(TryLockError::WouldBlock) => true,
            Err(_) => return Err(UNAVAILABLE),
        };
        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let flags = if occupied {
            flags
        } else {
            flags | libc::O_CREAT
        };
        // SAFETY: use a fixed leaf relative to the verified directory descriptor.
        let fd =
            unsafe { libc::openat(data.as_raw_fd(), c"owner.lock".as_ptr(), flags, 0o600_i32) };
        if fd < 0 {
            return Err(UNAVAILABLE);
        }
        // SAFETY: openat returned a new descriptor owned by this function.
        let owner = unsafe { File::from_raw_fd(fd) };
        let info = owner.metadata().map_err(|_| UNAVAILABLE)?;
        if !info.is_file() || info.uid() != uid || info.nlink() != 1 || info.mode() & 0o077 != 0 {
            return Err(UNAVAILABLE);
        }
        match owner.try_lock() {
            Ok(()) if !occupied => (),
            Err(TryLockError::WouldBlock) if desktop && occupied => {
                // A bounded shared lock on the private data directory is a one-bit
                // pulse. Retry a collision with the listener's brief exclusive probe.
                for _ in 0..4 {
                    match data.try_lock_shared() {
                        Ok(()) => {
                            std::thread::sleep(std::time::Duration::from_millis(750));
                            break;
                        }
                        Err(TryLockError::WouldBlock) => {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
                return Err(UNAVAILABLE);
            }
            _ => return Err(UNAVAILABLE),
        }
        Ok((
            Self {
                root: root.into(),
                _owner: owner,
                tmp,
            },
            guard,
            data,
        ))
    }

    pub fn ledger_path(&self) -> PathBuf {
        self.root.join("data/usage.sqlite3")
    }
    pub fn roots(&self) -> (PathBuf, PathBuf) {
        (self.root.join("kimi"), self.root.join("codex"))
    }

    fn live(&self) -> std::io::Result<crate::live::Live> {
        use std::{
            ffi::CString,
            os::fd::{AsRawFd, FromRawFd},
        };
        // Pinned at claim time. Never remove a leftover from an earlier process.
        let dir = self.tmp.as_raw_fd();
        let flags =
            libc::O_RDWR | libc::O_CLOEXEC | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW;
        for _ in 0..4 {
            // SAFETY: arc4random has no arguments or preconditions.
            let id = unsafe { (libc::arc4random(), libc::arc4random()) };
            let name = CString::new(format!("live-replay-{:08x}{:08x}", id.0, id.1)).unwrap();
            // SAFETY: dir is held open and name is a single NUL-terminated component.
            let fd = unsafe { libc::openat(dir, name.as_ptr(), flags, 0o600_i32) };
            if fd < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    continue;
                }
                return Err(error);
            }
            // SAFETY: openat returned an exclusively owned descriptor.
            let file = unsafe { File::from_raw_fd(fd) };
            // SAFETY: same directory descriptor and exclusive leaf as above.
            if unsafe { libc::unlinkat(dir, name.as_ptr(), 0) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            return crate::live::Live::with_replay_file(file);
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    }

    pub fn verify_store(&self) -> Result<(), ReadError> {
        let dir = self.root.join("data");
        if dir.canonicalize().map_err(|_| UNAVAILABLE)? != dir {
            return Err(UNAVAILABLE);
        }
        for suffix in ["", "-journal", "-wal", "-shm"] {
            match fs::symlink_metadata(dir.join(format!("usage.sqlite3{suffix}"))) {
                Ok(m) if m.is_file() && m.nlink() == 1 && m.mode() & 0o077 == 0 => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Err(UNAVAILABLE),
            }
        }
        Ok(())
    }

    pub fn open_ledger(&self) -> Result<Ledger, ReadError> {
        self.verify_store()?;
        let path = self.ledger_path();
        if !path.try_exists().map_err(|_| UNAVAILABLE)? {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .map_err(|_| UNAVAILABLE)?;
        }
        let db = Ledger::open_isolated(&path).map_err(|_| UNAVAILABLE)?;
        self.refresh_prices(&db)?;
        Ok(db)
    }

    fn refresh_prices(&self, db: &Ledger) -> Result<crate::monitor::Prices, ReadError> {
        use crate::{
            local_prices::{self, Load},
            monitor::Prices,
        };
        let base = Catalog {
            version: "synthetic-alpha-v1".into(),
            entries: vec![CatalogEntry {
                layer: Layer::Builtin,
                source: "kimi".into(),
                model: "alpha".into(),
                rule: Rule::Rates(["2", "0.2", "2.5", "10"].map(String::from)),
            }],
            multipliers: [("kimi".into(), "1".into())].into(),
            ..Catalog::default()
        };
        Ok(
            match local_prices::reload(db, &self.root.join("data"), &base) {
                Ok(Load::Builtin) => Prices::Builtin,
                Ok(Load::Override) => Prices::Local,
                Err(_) if db.has_active_catalog().map_err(|_| UNAVAILABLE)? => Prices::Retained,
                Err(_) => Prices::Unavailable,
            },
        )
    }
}
