use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};

use crate::catalog::Catalog;

use super::{APPLICATION_ID, Error, Ledger, Result, SCHEMA_VERSION};

const INITIAL_SCHEMA: &str = include_str!("../../migrations/0001_ledger.sql");
const CATALOG_SCHEMA: &str = include_str!("../../migrations/0002_price_catalog.sql");
const KIMI_SCHEMA: &str = include_str!("../../migrations/0003_kimi.sql");
const CLAUDE_SCHEMA: &str = include_str!("../../migrations/0004_claude_replay.sql");
const CODEX_SCHEMA: &str = include_str!("../../migrations/0005_codex_replay.sql");
const SYNC_SUCCESS_SCHEMA: &str = include_str!("../../migrations/0006_sync_success.sql");

pub(super) fn prepare_schema(db: &mut Connection) -> Result<()> {
    // Inspect before taking a write lock; BEGIN IMMEDIATE can initialize an empty file.
    let tx = db.transaction()?;
    match schema(&tx)? {
        (APPLICATION_ID, SCHEMA_VERSION) => {}
        (APPLICATION_ID, found) => return Err(Error::UnsupportedSchema { found }),
        (0, 0) => {
            let pages: i64 = tx.pragma_query_value(None, "page_count", |row| row.get(0))?;
            if pages != 0 {
                return Err(Error::ForeignDatabase);
            }
            tx.execute_batch(INITIAL_SCHEMA)?;
            tx.execute_batch(CATALOG_SCHEMA)?;
            tx.execute_batch(KIMI_SCHEMA)?;
            tx.execute_batch(CLAUDE_SCHEMA)?;
            tx.execute_batch(CODEX_SCHEMA)?;
            tx.execute_batch(SYNC_SUCCESS_SCHEMA)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        _ => return Err(Error::ForeignDatabase),
    }
    Ok(tx.commit()?)
}

fn schema(db: &Connection) -> rusqlite::Result<(i32, i32)> {
    Ok((
        db.pragma_query_value(None, "application_id", |row| row.get(0))?,
        db.pragma_query_value(None, "user_version", |row| row.get(0))?,
    ))
}

pub(super) fn active(db: &Connection) -> Result<Option<Catalog>> {
    let version: Option<String> = db
        .query_row(
            "SELECT version FROM price_catalog_active WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(version) = version else {
        return Ok(None);
    };
    by_version(db, &version).map(Some)
}

pub(super) fn by_version(db: &Connection, version: &str) -> Result<Catalog> {
    find_version(db, version)?
        .ok_or_else(|| Error::Catalog(format!("catalog version {version:?} is missing")))
}

fn find_version(db: &Connection, version: &str) -> Result<Option<Catalog>> {
    let contents: Option<String> = db
        .query_row(
            "SELECT catalog_json FROM price_catalog_versions WHERE version = ?1",
            [version],
            |row| row.get(0),
        )
        .optional()?;
    contents
        .map(|json| {
            let catalog: Catalog = serde_json::from_str(&json)
                .map_err(|error| Error::Catalog(format!("invalid stored catalog: {error}")))?;
            if catalog.version != version {
                return Err(Error::Catalog(
                    "stored catalog has the wrong version".into(),
                ));
            }
            Ok(catalog)
        })
        .transpose()
}

impl Ledger {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn active_catalog(&self) -> Result<Option<Catalog>> {
        active(&self.db)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn compatible_price_version(&self, requested: &Catalog) -> Result<bool> {
        Ok(find_version(&self.db, &requested.version)?.is_none_or(|current| current == *requested))
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    pub(crate) fn has_active_catalog(&self) -> Result<bool> {
        Ok(active(&self.db)?.is_some())
    }

    /// Upgrades only this tool's v1 experimental ledger, leaving a standalone v1 backup.
    /// `backup_path` must be new, in an existing directory supporting hard links.
    pub fn upgrade_v1_with_backup(
        path: impl AsRef<Path>,
        backup_path: impl AsRef<Path>,
    ) -> Result<()> {
        upgrade_with_backup(path.as_ref(), backup_path.as_ref(), 1)
    }

    /// Upgrades a v2 ledger only after a standalone, consistent v2 backup has been published.
    pub fn upgrade_v2_with_backup(
        path: impl AsRef<Path>,
        backup_path: impl AsRef<Path>,
    ) -> Result<()> {
        upgrade_with_backup(path.as_ref(), backup_path.as_ref(), 2)
    }

    /// Upgrades a v3 ledger only after a standalone, consistent v3 backup has been published.
    pub fn upgrade_v3_with_backup(
        path: impl AsRef<Path>,
        backup_path: impl AsRef<Path>,
    ) -> Result<()> {
        upgrade_with_backup(path.as_ref(), backup_path.as_ref(), 3)
    }

    /// Upgrades a v4 ledger only after a standalone, consistent v4 backup has been published.
    pub fn upgrade_v4_with_backup(
        path: impl AsRef<Path>,
        backup_path: impl AsRef<Path>,
    ) -> Result<()> {
        upgrade_with_backup(path.as_ref(), backup_path.as_ref(), 4)
    }

    /// Upgrades a v5 ledger only after a standalone, consistent v5 backup has been published.
    pub fn upgrade_v5_with_backup(
        path: impl AsRef<Path>,
        backup_path: impl AsRef<Path>,
    ) -> Result<()> {
        upgrade_with_backup(path.as_ref(), backup_path.as_ref(), 5)
    }

    /// Activates a validated snapshot without repricing any existing events.
    pub fn activate_catalog(&self, catalog: &Catalog) -> Result<()> {
        let catalog = catalog.validated().map_err(Error::Catalog)?;
        // Polls overwhelmingly reload the same snapshot. A no-op IMMEDIATE
        // transaction can still queue behind other writers and delay shutdown.
        // Compare the entire immutable version within one read snapshot.
        {
            let read = self.db.unchecked_transaction()?;
            let current: bool = read.query_row(
                "SELECT EXISTS(SELECT 1 FROM price_catalog_active WHERE singleton = 1 AND version = ?1)",
                [&catalog.version],
                |row| row.get(0),
            )?;
            if current && find_version(&read, &catalog.version)?.as_ref() == Some(&catalog) {
                read.commit()?;
                return Ok(());
            }
            read.commit()?;
        }
        // Re-read under the write lock in case the active version changed.
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        match find_version(&tx, &catalog.version)? {
            Some(existing) if existing != catalog => {
                return Err(Error::Catalog(format!(
                    "catalog version {:?} already exists with different content",
                    catalog.version
                )));
            }
            Some(_) => {}
            None => {
                let contents = serde_json::to_string(&catalog)
                    .map_err(|error| Error::Catalog(format!("cannot encode catalog: {error}")))?;
                tx.execute(
                    "INSERT INTO price_catalog_versions (version, catalog_json) VALUES (?1, ?2)",
                    params![catalog.version, contents],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO price_catalog_active (singleton, version) VALUES (1, ?1) \
             ON CONFLICT (singleton) DO UPDATE SET version = excluded.version \
             WHERE price_catalog_active.version != excluded.version",
            [&catalog.version],
        )?;
        Ok(tx.commit()?)
    }
}

fn upgrade_with_backup(path: &Path, backup: &Path, expected: i32) -> Result<()> {
    let mut reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let inspection = reader.transaction()?;
    require_version(&inspection, expected)?;
    inspection.commit()?;

    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_version(&tx, expected)?;
    // Hold the writer lock while the reader backs up committed pages, including the WAL.
    save_backup(&reader, backup)?;
    drop(reader);
    if expected < 2 {
        tx.execute_batch(CATALOG_SCHEMA)?;
    }
    if expected < 3 {
        tx.execute_batch(KIMI_SCHEMA)?;
    }
    if expected < 4 {
        tx.execute_batch(CLAUDE_SCHEMA)?;
    }
    if expected < 5 {
        tx.execute_batch(CODEX_SCHEMA)?;
    }
    tx.execute_batch(SYNC_SUCCESS_SCHEMA)?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(tx.commit()?)
}

fn require_version(db: &Connection, expected: i32) -> Result<()> {
    match schema(db)? {
        (APPLICATION_ID, version) if version == expected => Ok(()),
        (APPLICATION_ID, found) => Err(Error::UnsupportedSchema { found }),
        _ => Err(Error::ForeignDatabase),
    }
}

fn save_backup(reader: &Connection, backup_path: &Path) -> Result<()> {
    let destination = std::path::absolute(backup_path).map_err(backup_io)?;
    let (Some(parent), Some(filename)) = (destination.parent(), destination.file_name()) else {
        return Err(Error::Catalog("backup destination must name a file".into()));
    };
    let filename = filename.to_string_lossy().to_ascii_lowercase();
    if ["-journal", "-wal", "-shm"]
        .iter()
        .any(|suffix| filename.ends_with(suffix))
    {
        return Err(Error::Catalog(
            "backup destination cannot be a SQLite sidecar".into(),
        ));
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut candidate = destination.as_os_str().to_owned();
        candidate.push(suffix);
        match fs::symlink_metadata(candidate) {
            Ok(_) => {
                return Err(Error::Catalog(
                    "backup destination or its SQLite sidecar already exists".into(),
                ));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(backup_io(error)),
        }
    }
    let staging = BackupStage::create(parent)?;
    let snapshot = staging.0.join("snapshot.sqlite3");
    let name = snapshot
        .to_str()
        .ok_or_else(|| Error::Catalog("backup staging path is not UTF-8".into()))?;
    reader.execute("VACUUM main INTO ?1", [name])?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&snapshot)
        .map_err(backup_io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(backup_io)?;
    }
    file.sync_all().map_err(backup_io)?;
    // Publish without replacing anything at the destination, even if created concurrently.
    fs::hard_link(snapshot, &destination).map_err(backup_io)?;
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(backup_io)?;
    Ok(())
}

fn backup_io(error: std::io::Error) -> Error {
    Error::Catalog(format!("ledger upgrade backup: {error}"))
}

struct BackupStage(PathBuf);

impl BackupStage {
    fn create(parent: &Path) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                ".ledger-upgrade-backup-{}-{id}",
                std::process::id()
            ));
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(backup_io(error)),
            }
        }
    }
}

impl Drop for BackupStage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
