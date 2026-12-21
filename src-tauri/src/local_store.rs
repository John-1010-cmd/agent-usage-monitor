//! Explicit, offline bootstrap for one trusted Rust owner, never an IPC path.
//! The caller supplies an existing private application root and must exclude
//! external maintenance and SQLite connections for the duration of the store.
//! Opening a store never scans generations, migrates or repairs a database.

mod activation;
pub use activation::Activation;
use activation::Active;

pub use crate::ledger::maintenance::Error;
use crate::ledger::{
    Ledger,
    maintenance::{
        files::{DATABASE, Dir, PRICES},
        require_schema,
    },
};
use rusqlite::{Connection, OpenFlags};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

type Result<T> = std::result::Result<T, Error>;
type Id = (u64, u64);
const SUBDIRECTORY: &str = "local-data";

fn next_instance() -> Result<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| Error::Storage)
}

fn id(meta: &Metadata) -> Id {
    (meta.dev(), meta.ino())
}

fn check_directory(path: &Path) -> Result<Id> {
    // Dir::existing checks ownership and rejects links in every component.
    let dir = Dir::existing(path)?;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.mode() & 0o7777 != 0o700 {
        return Err(Error::UnsafePath);
    }
    dir.recheck()?;
    Ok(id(&meta))
}

fn private_file(path: &Path) -> Result<Id> {
    let meta = fs::symlink_metadata(path)?;
    // SAFETY: geteuid takes no arguments.
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o7777 != 0o600
    {
        return Err(Error::UnsafePath);
    }
    Ok(id(&meta))
}

fn inspect(dir: &Dir<'_>) -> Result<Id> {
    let path = dir.db_path();
    let expected = private_file(&path)?;
    let price = path.with_file_name(PRICES.to_str().map_err(|_| Error::UnsafePath)?);
    match private_file(&price) {
        Ok(_) | Err(Error::Missing) => (),
        Err(other) => return Err(other),
    }
    // Even valid sidecars require a separate recovery procedure. Do not
    // accidentally roll back a hot journal while inspecting a candidate.
    if dir.database(true)? != expected {
        return Err(Error::Changed);
    }
    Ok(expected)
}

pub struct Store {
    // Drop the connection before releasing the cooperative ownership lock.
    db: Ledger,
    root: PathBuf,
    owner: File,
    folder_id: Id,
    database_id: Id,
    active: Active,
    generation: String,
    instance: u64,
}

impl Store {
    pub(crate) fn directory(&self) -> PathBuf {
        self.root.join(&self.active.generation)
    }

    pub fn data_directory(&self) -> Result<PathBuf> {
        self.ledger()?;
        Ok(self.directory())
    }

    /// Stable across reopen, fresh on every activation (including rollback).
    pub fn generation(&self) -> &str {
        &self.generation
    }

    pub(crate) fn instance_id(&self) -> u64 {
        self.instance
    }

    pub fn commit(&self, generation: &str, batch: crate::ledger::Batch<'_>) -> Result<()> {
        if generation != self.generation() {
            return Err(Error::Changed);
        }
        self.ledger()?.commit(batch).map_err(|_| Error::Conflict)
    }

    /// Capture the selected store only. The caller holds the owner lock and
    /// must quiesce price editors and collectors for the duration of backup.
    pub fn backup(
        &self,
        destination: &Path,
        base: &crate::catalog::Catalog,
    ) -> Result<crate::ledger::maintenance::Report> {
        self.ledger()?;
        crate::ledger::maintenance::backup(&self.directory(), destination, base)
    }

    /// Recheck the fixed location on each checkout. Keep borrows short and
    /// coordinate all maintenance before taking another reference.
    pub fn ledger(&self) -> Result<&Ledger> {
        if check_directory(&self.root)? != id(&self.owner.metadata()?)
            || Active::read(&self.root)? != self.active
            || !self.active.matches(self.folder_id, self.database_id)
        {
            return Err(Error::Changed);
        }
        let path = self.directory();
        if check_directory(&path)? != self.folder_id
            || inspect(&Dir::existing(&path)?)? != self.database_id
        {
            return Err(Error::Changed);
        }
        Ok(&self.db)
    }
}

/// Create the fixed subdirectory exclusively. A failed or interrupted
/// initialization leaves its files untouched for explicit inspection.
pub fn initialize(root: &Path) -> Result<Store> {
    acquire(root, true)
}

/// Require a standalone, intact v6 database. This path never initializes
/// an empty file and never opens SQLite with SQLITE_OPEN_CREATE.
pub fn open_existing(root: &Path) -> Result<Store> {
    acquire(root, false)
}

fn acquire(root: &Path, create: bool) -> Result<Store> {
    let root_id = check_directory(root)?;
    let owner = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)?;
    owner.try_lock().map_err(|_| Error::Storage)?;
    if id(&owner.metadata()?) != root_id || check_directory(root)? != root_id {
        return Err(Error::Changed);
    }
    let active = Active::read(root)?;
    if create && active.generation != SUBDIRECTORY {
        return Err(Error::AlreadyExists);
    }
    let path = root.join(&active.generation);
    let dir = if create {
        Dir::new(&path, "local-")?
    } else {
        fs::symlink_metadata(&path)?;
        Dir::existing(&path)?
    };
    let folder_id = check_directory(&path)?;
    if create {
        dir.write(DATABASE, &[])?;
    }
    let database_id = inspect(&dir)?;
    if !active.matches(folder_id, database_id) {
        return Err(Error::Changed);
    }
    if create {
        // The exclusive empty file is the only permissible initialization target.
        drop(Ledger::open_isolated(&dir.db_path()).map_err(|_| Error::Storage)?);
        if inspect(&dir)? != database_id {
            return Err(Error::Changed);
        }
    }
    let db = checked_database(&dir, database_id)?;
    let store = Store {
        db,
        root: root.to_owned(),
        owner,
        folder_id,
        database_id,
        generation: active.token(root_id, folder_id, database_id)?,
        active,
        instance: next_instance()?,
    };
    store.ledger()?;
    Ok(store)
}

fn checked_database(dir: &Dir<'_>, expected: Id) -> Result<Ledger> {
    // Close the header descriptor *before* opening SQLite. Closing another
    // descriptor later can release process-wide SQLite record locks on Unix.
    {
        let mut header = [0; 20];
        let mut file = dir.read(DATABASE)?;
        if id(&file.metadata()?) != expected {
            return Err(Error::Changed);
        }
        file.read_exact(&mut header).map_err(|_| Error::Corrupt)?;
        if &header[..16] != b"SQLite format 3\0" {
            return Err(Error::Corrupt);
        }
        // WAL mode can create -shm and -wal even during schema inspection.
        if header[18..] != [1, 1] {
            return Err(Error::Incompatible);
        }
    }
    if inspect(dir)? != expected {
        return Err(Error::Changed);
    }
    let mut db = Connection::open_with_flags(
        dir.db_path(),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.pragma_update(None, "trusted_schema", false)?;
    db.pragma_update(None, "temp_store", "MEMORY")?;
    let tx = db.transaction()?;
    require_schema(&tx)?;
    let integrity: String = tx.pragma_query_value(None, "integrity_check", |r| r.get(0))?;
    if integrity != "ok" || tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(Error::Corrupt);
    }
    tx.commit()?;
    Ok(Ledger::from_checked_store(db))
}
