//! Upgrade an offline, standalone historical database on a private copy.
use super::*;
use std::io::Read;

const MIGRATIONS: [&str; SCHEMA_VERSION as usize] = [
    include_str!("../../../migrations/0001_ledger.sql"),
    include_str!("../../../migrations/0002_price_catalog.sql"),
    include_str!("../../../migrations/0003_kimi.sql"),
    include_str!("../../../migrations/0004_claude_replay.sql"),
    include_str!("../../../migrations/0005_codex_replay.sql"),
    include_str!("../../../migrations/0006_sync_success.sql"),
];

/// The caller must quiesce the old store first. Never open the original
/// with SQLite, recover sidecars, change permissions or publish in place.
pub fn migrate_into(source_dir: &Path, candidate_dir: &Path, base: &Catalog) -> Result<Report> {
    let source = Dir::existing(source_dir)?;
    let id = source.database(true)?;
    let prices = source.prices()?;
    let original = source.checksum(false)?;
    let target = Dir::new(candidate_dir, "candidate-")?;
    source.copy_database(&target, original.0)?;
    if target.checksum(false)? != original {
        return Err(Error::Changed);
    }
    let mut header = [0; 20];
    target
        .read(DATABASE)?
        .read_exact(&mut header)
        .map_err(|_| Error::Corrupt)?;
    if &header[..16] != b"SQLite format 3\0" || header[18..] != [1, 1] {
        return Err(Error::Incompatible);
    }
    let target_id = target.database(true)?;
    let mut db = connect(&target, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let app: i32 = tx.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: i32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if app != APPLICATION_ID || !(1..SCHEMA_VERSION).contains(&version) {
        return Err(Error::Incompatible);
    }
    let (before, remaining) = MIGRATIONS.split_at(version as usize);
    let reference = Connection::open_in_memory()?;
    for sql in before {
        reference.execute_batch(sql)?;
    }
    if definitions(&tx)? != definitions(&reference)? {
        return Err(Error::Incompatible);
    }
    for sql in remaining {
        tx.execute_batch(sql)?;
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    require_schema(&tx)?;
    tx.commit()?;
    let copy = Ledger { db };
    if let Some(bytes) = prices.as_deref() {
        if catalog_store::active(&copy.db)
            .map_err(|_| Error::Prices)?
            .is_none()
        {
            let catalog = local_prices::compose(base, bytes).map_err(|_| Error::Prices)?;
            copy.activate_catalog(&catalog).map_err(|_| Error::Prices)?;
        }
        target.write(PRICES, bytes)?;
    }
    drop(copy);
    let at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Storage)?
        .as_millis()
        .try_into()
        .map_err(|_| Error::Storage)?;
    let report = describe(&target, base, at_ms, None, true)?;
    if target.database(true)? != target_id
        || source.database(true)? != id
        || source.checksum(false)? != original
        || source.prices()? != prices
        || target.prices()? != prices
    {
        return Err(Error::Changed);
    }
    publish(&target, report)
}
