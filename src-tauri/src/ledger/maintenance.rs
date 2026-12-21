//! Offline, local v6 snapshots for a trusted Rust caller. The coordinator
//! must stop collectors and price-file editors before backup. The SQLite
//! writer lock also excludes other connections during the actual copy.
//! Restoration only produces a new candidate, never switches an active DB.
//! Digests detect damage and stale previews; they do not authenticate a
//! backup supplied by another user. Nothing here accepts WebView requests.

pub(crate) mod files;
mod migrate;
pub use migrate::migrate_into;

use super::{APPLICATION_ID, Ledger, SCHEMA_VERSION, catalog_store};
use crate::{catalog::Catalog, local_prices, sync::Source};
use files::{DATABASE, Dir, MANIFEST, PRICES};
use rusqlite::{
    Connection, OpenFlags, TransactionBehavior,
    backup::{Backup, StepResult},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt::Write,
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    UnsafePath,
    Missing,
    AlreadyExists,
    Storage,
    Incompatible,
    Corrupt,
    Prices,
    Changed,
    Conflict,
    Input(crate::sync::Failure),
}

type Result<T> = std::result::Result<T, Error>;

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::AlreadyExists => Self::AlreadyExists,
            _ => Self::Storage,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

#[derive(Debug, Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub revision: u64,
    pub events: u64,
    pub estimated: u64,
    pub cursors: u64,
    pub baselines: u64,
    pub pending: u64,
    pub last_success_ms: Option<i64>,
}

/// The base ledger and its price override share one committed point. A
/// derived Codex candidate is explicitly distinguished from an exact copy.
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub format: u32,
    /// Snapshot point, not the occurrence time of imported Codex events.
    pub at_ms: u64,
    pub rebuilt_from_sha256: Option<String>,
    pub schema: i32,
    pub historical_revision: u64,
    pub sources: BTreeMap<String, Coverage>,
    pub ledger_bytes: u64,
    pub ledger_sha256: String,
    pub override_sha256: Option<String>,
    /// Includes the full effective catalog, version, aliases and multipliers.
    pub active_catalog_sha256: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    report: Report,
    sha256: String,
}

fn hex(digest: [u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest {
        write!(out, "{byte:02x}").expect("formatting a string");
    }
    out
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    hex(Sha256::digest(bytes).into())
}

pub(crate) fn check_override(directory: &Path, expected: Option<&str>) -> Result<()> {
    let prices = Dir::existing(directory)?.prices()?;
    if prices.as_deref().map(digest).as_deref() != expected {
        return Err(Error::Changed);
    }
    Ok(())
}

fn encoded(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| Error::Corrupt)
}

fn connect(dir: &Dir<'_>, mode: OpenFlags) -> Result<Connection> {
    let db = Connection::open_with_flags(dir.db_path(), mode | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.pragma_update(None, "trusted_schema", false)?;
    db.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(db)
}

pub(crate) fn epoch(ledger: &Ledger) -> Result<super::PreviewEpoch> {
    super::PreviewEpoch::read(&ledger.db).map_err(|_| Error::Storage)
}

pub(crate) fn guard<'a>(
    ledger: &'a Ledger,
    expected: &super::PreviewEpoch,
) -> Result<rusqlite::Transaction<'a>> {
    let guard = rusqlite::Transaction::new_unchecked(&ledger.db, TransactionBehavior::Immediate)?;
    ledger
        .check_preview_epoch(expected)
        .map_err(|_| Error::Changed)?;
    Ok(guard)
}

fn definitions(db: &Connection) -> rusqlite::Result<Vec<String>> {
    db.prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY type,name")?
        .query_map([], |row| row.get(0))?
        .collect()
}

pub(crate) fn require_schema(db: &Connection) -> Result<()> {
    let application: i32 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: i32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if (application, version) != (APPLICATION_ID, SCHEMA_VERSION) {
        return Err(Error::Incompatible);
    }
    // A copied application id alone does not establish the expected layout.
    let reference = Ledger::open(":memory:").map_err(|_| Error::Storage)?;
    if definitions(db)? != definitions(&reference.db)? {
        return Err(Error::Incompatible);
    }
    Ok(())
}

fn validate_prices(
    db: &Connection,
    base: &Catalog,
    bytes: Option<&[u8]>,
) -> Result<Option<String>> {
    let active = catalog_store::active(db).map_err(|_| Error::Prices)?;
    let Some(active) = active else {
        return if bytes.is_some() {
            Err(Error::Prices)
        } else {
            Ok(None)
        };
    };
    let expected = match bytes {
        Some(bytes) => local_prices::compose(base, bytes).map_err(|_| Error::Prices)?,
        None => base.validated().map_err(|_| Error::Prices)?,
    };
    if expected != active {
        return Err(Error::Prices);
    }
    Ok(Some(digest(&encoded(&active)?)))
}

fn coverage(db: &Ledger, source: Source) -> Result<Coverage> {
    let name = source.name();
    let count = |sql: &str| db.db.query_row(sql, [name], |r| r.get::<_, u64>(0));
    let mut pending = count("SELECT count(*) FROM pending_ingest WHERE source=?1")?;
    if source == Source::Kimi {
        pending += db.preview_pending(source).map_err(|_| Error::Corrupt)?;
    }
    Ok(Coverage {
        revision: db.source_revision(name).map_err(|_| Error::Corrupt)?,
        events: count("SELECT count(*) FROM usage_events WHERE source=?1")?,
        estimated: count(
            "SELECT count(*) FROM usage_events WHERE source=?1 AND charge IS NOT NULL",
        )?,
        cursors: count("SELECT count(*) FROM ingest_cursors WHERE source=?1")?,
        baselines: count(if source.is_antigravity() {
            "SELECT count(*) FROM ingest_baselines WHERE source=?1 AND baseline_key NOT GLOB '@ag-v1:*'"
        } else {
            "SELECT count(*) FROM ingest_baselines WHERE source=?1"
        })?,
        pending,
        last_success_ms: db
            .last_sync_success_ms(source)
            .map_err(|_| Error::Corrupt)?,
    })
}

fn describe(
    dir: &Dir<'_>,
    base: &Catalog,
    at_ms: u64,
    rebuilt_from: Option<&str>,
    sync: bool,
) -> Result<Report> {
    if rebuilt_from.is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(Error::Corrupt);
    }
    let id = dir.database(true)?;
    let prices = dir.prices()?;
    let (ledger_bytes, ledger_sha256) = dir.checksum(sync)?;
    let db = Ledger {
        db: connect(dir, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
    };
    let view = db.db.unchecked_transaction()?;
    require_schema(&view)?;
    let mode: String = view.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
    let integrity: String = view.pragma_query_value(None, "integrity_check", |r| r.get(0))?;
    if mode != "delete"
        || integrity != "ok"
        || view.prepare("PRAGMA foreign_key_check")?.exists([])?
    {
        return Err(Error::Corrupt);
    }
    let active_catalog_sha256 = validate_prices(&view, base, prices.as_deref())?;
    let mut sources = BTreeMap::new();
    for source in Source::ALL {
        let state = coverage(&db, source)?;
        // An untouched v6 bundle must still match its three-source manifest.
        if !source.is_antigravity() || state != Coverage::default() {
            sources.insert(source.name().to_owned(), state);
        }
    }
    let total: u64 = view.query_row("SELECT count(*) FROM usage_events", [], |r| r.get(0))?;
    if sources.values().map(|s| s.events).sum::<u64>() != total {
        return Err(Error::Incompatible);
    }
    let historical_revision = db.historical_revision().map_err(|_| Error::Corrupt)?;
    view.commit()?;
    drop(db);
    if dir.database(true)? != id || prices != dir.prices()? {
        return Err(Error::Changed);
    }
    Ok(Report {
        format: 1,
        at_ms,
        rebuilt_from_sha256: rebuilt_from.map(str::to_owned),
        schema: SCHEMA_VERSION,
        historical_revision,
        sources,
        ledger_bytes,
        ledger_sha256,
        override_sha256: prices.as_deref().map(digest),
        active_catalog_sha256,
    })
}

// The manifest is the final publication marker. Never reuse an incomplete
// directory after an interruption or failed write.
fn publish(dir: &Dir<'_>, report: Report) -> Result<Report> {
    let sha256 = digest(&encoded(&report)?);
    let manifest = Manifest { report, sha256 };
    dir.recheck()?;
    dir.write(MANIFEST, &encoded(&manifest)?)?;
    dir.recheck()?;
    Ok(manifest.report)
}

fn snapshot_into(snapshot: &Connection, target: &Dir<'_>) -> Result<()> {
    target.write(DATABASE, &[])?;
    let id = target.database(true)?;
    let mut output = connect(target, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let result = Backup::new(snapshot, &mut output)?.step(-1)?;
    if !matches!(result, StepResult::Done) {
        return Err(Error::Storage);
    }
    // Backup copied the source page-one journal flags. The writer opened an
    // empty file and can still report DELETE from its pager cache. Load the
    // copied header on a fresh handle before converting this copy out of WAL.
    output.close().map_err(|_| Error::Storage)?;
    if target.database(true)? != id {
        return Err(Error::Changed);
    }
    let output = connect(target, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // Nobody may read this unpublished copy. Exclusive locking before the
    // first schema read keeps SQLite from creating a shared-memory sidecar
    // while it opens the copied WAL header. Never change the source mode.
    let locking: String =
        output.pragma_update_and_check(None, "locking_mode", "EXCLUSIVE", |r| r.get(0))?;
    if locking != "exclusive" {
        return Err(Error::Storage);
    }
    require_schema(&output)?;
    let mode: String =
        output.pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get(0))?;
    if mode != "delete" {
        return Err(Error::Storage);
    }
    output.close().map_err(|_| Error::Storage)?;
    if target.database(true)? != id {
        return Err(Error::Changed);
    }
    Ok(())
}

/// Both directories must be absolute. The source holds usage.sqlite3 and
/// optionally model-pricing.json. The new backup-* directory and the live
/// directory's parent are never scanned. Pass the runtime's base price list.
pub fn backup(source_dir: &Path, new_backup_dir: &Path, base: &Catalog) -> Result<Report> {
    let source = Dir::existing(source_dir)?;
    let id = source.database(false)?;
    let reader = connect(&source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    require_schema(&reader)?;
    // Use a separate reader: backing up the connection holding a write
    // transaction would be busy. IMMEDIATE pins the committed point in WAL too.
    let mut writer = connect(&source, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let barrier = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snapshot = reader.unchecked_transaction()?;
    require_schema(&snapshot)?;
    let at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Storage)?
        .as_millis()
        .try_into()
        .map_err(|_| Error::Storage)?;
    let prices = source.prices()?;
    let active = validate_prices(&snapshot, base, prices.as_deref())?;
    let target = Dir::new(new_backup_dir, "backup-")?;
    snapshot_into(&snapshot, &target)?;
    if let Some(contents) = &prices {
        target.write(PRICES, contents)?;
    }
    if source.database(false)? != id || source.prices()? != prices {
        return Err(Error::Changed);
    }
    snapshot.commit()?;
    barrier.commit()?;
    let report = describe(&target, base, at_ms, None, true)?;
    if active != report.active_catalog_sha256
        || prices.as_deref().map(digest) != report.override_sha256
    {
        return Err(Error::Changed);
    }
    publish(&target, report)
}

/// A reviewed, single-use point in time. The caller must obtain explicit
/// confirmation before consuming it. No handles to the live ledger are held.
pub struct RestorePreview<'a> {
    dir: Dir<'a>,
    base: &'a Catalog,
    report: Report,
}

pub fn inspect<'a>(backup_dir: &'a Path, base: &'a Catalog) -> Result<RestorePreview<'a>> {
    let dir = Dir::existing(backup_dir)?;
    let report = verify(&dir, base)?;
    Ok(RestorePreview { dir, base, report })
}

fn verify(dir: &Dir<'_>, base: &Catalog) -> Result<Report> {
    dir.recheck()?;
    let bytes = dir.bytes(MANIFEST, 16 * 1024)?;
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|_| Error::Corrupt)?;
    if manifest.report.format != 1 || manifest.report.schema != SCHEMA_VERSION {
        return Err(Error::Incompatible);
    }
    if digest(&encoded(&manifest.report)?) != manifest.sha256
        || manifest.report
            != describe(
                dir,
                base,
                manifest.report.at_ms,
                manifest.report.rebuilt_from_sha256.as_deref(),
                false,
            )?
        || bytes != dir.bytes(MANIFEST, 16 * 1024)?
    {
        return Err(Error::Corrupt);
    }
    Ok(manifest.report)
}

impl RestorePreview<'_> {
    pub fn report(&self) -> &Report {
        &self.report
    }

    pub(super) fn projection(&self) -> Result<Ledger> {
        self.dir.database(true)?;
        let db = Ledger {
            db: connect(&self.dir, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
        };
        let (copy, _) = db.import_copy().map_err(|e| match e {
            super::Error::PreviewLimit => Error::Input(crate::sync::Failure::PreviewLimit),
            _ => Error::Storage,
        })?;
        drop(db);
        if verify(&self.dir, self.base)? != self.report {
            return Err(Error::Changed);
        }
        Ok(copy)
    }

    /// Only serialize the main database. Memory-only touched-key triggers
    /// and the reviewer's transient input seals never enter the bundle.
    pub(super) fn publish_codex(
        self,
        path: &Path,
        copy: &Ledger,
        verify_inputs: impl Fn() -> Result<()>,
    ) -> Result<Report> {
        if verify(&self.dir, self.base)? != self.report {
            return Err(Error::Changed);
        }
        verify_inputs()?;
        let target = Dir::new(path, "candidate-")?;
        snapshot_into(&copy.db, &target)?;
        if let Some(bytes) = self.dir.prices()? {
            target.write(PRICES, &bytes)?;
        }
        let report = describe(
            &target,
            self.base,
            self.report.at_ms,
            Some(&self.report.ledger_sha256),
            true,
        )?;
        if report.override_sha256 != self.report.override_sha256
            || report.active_catalog_sha256 != self.report.active_catalog_sha256
            || Source::ALL
                .into_iter()
                .filter(|s| *s != Source::Codex)
                .any(|s| report.sources.get(s.name()) != self.report.sources.get(s.name()))
            || report.sources["codex"] != coverage(copy, Source::Codex)?
            || Some(report.historical_revision) != self.report.historical_revision.checked_add(1)
        {
            return Err(Error::Changed);
        }
        verify_inputs()?;
        publish(&target, report)
    }

    /// Create an independent candidate-* directory. A later, separately
    /// authorized cutover must retire old connections, plans and query tokens.
    pub fn restore_into(self, new_candidate_dir: &Path) -> Result<Report> {
        self.copy_into(new_candidate_dir, "candidate-", true)
    }

    pub(crate) fn stage(self, path: &Path) -> Result<Report> {
        self.copy_into(path, "generation-", false)
    }

    fn copy_into(self, path: &Path, prefix: &str, manifest: bool) -> Result<Report> {
        if verify(&self.dir, self.base)? != self.report {
            return Err(Error::Changed);
        }
        let dest = Dir::new(path, prefix)?;
        self.dir.copy_database(&dest, self.report.ledger_bytes)?;
        if let Some(bytes) = self.dir.prices()? {
            dest.write(PRICES, &bytes)?;
        }
        if describe(
            &dest,
            self.base,
            self.report.at_ms,
            self.report.rebuilt_from_sha256.as_deref(),
            true,
        )? != self.report
        {
            return Err(Error::Changed);
        }
        if manifest {
            publish(&dest, self.report)
        } else {
            dest.sync()?;
            Ok(self.report)
        }
    }
}
