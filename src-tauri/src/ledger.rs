use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
    path::Path,
};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    catalog::{Catalog, Decision},
    pricing::{Charge, Price, Tokens},
};

#[cfg(all(test, unix))]
#[path = "../tests/crash_recovery/mod.rs"]
mod crash_recovery;

mod antigravity_store;
pub mod backfill;
mod catalog_store;
mod claude_store;
mod codex_store;
mod dashboard_read;
mod effects;
pub mod history;
pub use effects::Effects;
mod kimi_store;
#[cfg(unix)]
pub mod maintenance;
mod preview;
#[cfg(unix)]
pub mod rebuild;
pub(crate) use preview::{FileProjection, PreparedBatch, PreviewEpoch};
mod readonly;
mod sync_status;

#[derive(Clone, Debug, Default)]
pub struct Candidate {
    pub key: String,
    /// Adapter-assigned trusted snapshot revision, not arrival order. Tokens replace, not merge.
    pub revision: u64,
    /// Trusted UTC event time only; None does not erase an already known time.
    pub occurred_at_ms: Option<i64>,
    pub session: Option<String>,
    pub response: Option<String>,
    pub raw_model: Option<String>,
    pub tokens: Tokens,
    /// Legacy direct offer, used only when no catalog is active and no estimate is frozen.
    pub price: Option<Price>,
}

pub struct Batch<'a> {
    pub source: &'a str,
    pub stream: &'a str,
    pub from: u64,
    pub through: u64,
    pub events: &'a [Candidate],
    pub states: &'a [IngestChange],
}

pub enum IngestChange {
    /// Required exactly once for state changes; also guards event-only batches that depend on state.
    ExpectSourceRevision(u64),
    SetBaseline {
        key: String,
        cumulative_output: u64,
    },
    SetPending {
        key: String,
        cumulative_output: u64,
        dependency_key: String,
    },
    RemovePending {
        key: String,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub struct Pending {
    pub cumulative_output: u64,
    pub dependency_key: String,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Row {
    pub source: String,
    pub key: String,
    pub revision: u64,
    pub occurred_at_ms: Option<i64>,
    pub session: Option<String>,
    pub response: Option<String>,
    pub raw_model: Option<String>,
    pub tokens: Tokens,
    pub price: Option<Price>,
    pub charge: Option<Charge>,
    pub first_ingest_seq: u64,
    pub pricing_audit: Option<PricingAudit>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PricingAudit {
    pub catalog_version: String,
    pub decision: Decision,
    /// Once estimated, later evidence cannot unfreeze the version.
    pub frozen: bool,
}

pub struct Ledger {
    db: Connection,
}

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    ForeignDatabase,
    UnsupportedSchema { found: i32 },
    Catalog(String),
    InvalidEvent { key: String, reason: String },
    RevisionConflict { key: String, revision: u64 },
    CursorConflict { expected: u64, actual: u64 },
    CursorRewind { from: u64, through: u64 },
    SourceRevisionConflict { expected: u64, actual: u64 },
    MissingSourceRevision,
    DuplicateSourceRevision,
    PreviewConflict,
    PreviewLimit,
    GrantExpired,
    KimiCheckpointConflict,
    InvalidKimiBatch,
    ClaudeCheckpointConflict,
    InvalidClaudeBatch,
    ClaudeEvidenceConflict(&'static str),
    CodexConflict(&'static str),
}

type Result<T> = std::result::Result<T, Error>;

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "ledger SQLite: {error}"),
            Self::ForeignDatabase => {
                f.write_str("refusing to initialize a foreign SQLite database")
            }
            Self::UnsupportedSchema { found } => write!(
                f,
                "ledger schema {found} is unsupported (expected {SCHEMA_VERSION})"
            ),
            Self::Catalog(reason) => write!(f, "ledger catalog: {reason}"),
            Self::InvalidEvent { key, reason } => write!(f, "invalid event {key:?}: {reason}"),
            Self::RevisionConflict { key, revision } => {
                write!(f, "conflicting evidence for {key:?} at revision {revision}")
            }
            Self::CursorConflict { expected, actual } => {
                write!(f, "expected cursor {expected}, found {actual}")
            }
            Self::CursorRewind { from, through } => {
                write!(f, "cursor would move backward from {from} to {through}")
            }
            Self::SourceRevisionConflict { expected, actual } => {
                write!(f, "expected source revision {expected}, found {actual}")
            }
            Self::MissingSourceRevision => {
                f.write_str("ingest state changes require a source revision")
            }
            Self::DuplicateSourceRevision => {
                f.write_str("batch contains more than one source revision")
            }
            Self::PreviewConflict => f.write_str("ledger changed since preview"),
            Self::PreviewLimit => f.write_str("ledger exceeds preview limit"),
            Self::GrantExpired => f.write_str("follow grant expired or was cancelled"),
            Self::KimiCheckpointConflict => f.write_str("Kimi file checkpoint changed"),
            Self::InvalidKimiBatch => f.write_str("invalid Kimi byte batch"),
            Self::CodexConflict(reason) => write!(f, "Codex replay conflict: {reason}"),
            Self::ClaudeCheckpointConflict => f.write_str("Claude file checkpoint changed"),
            Self::InvalidClaudeBatch => f.write_str("invalid Claude byte batch"),
            Self::ClaudeEvidenceConflict(reason) => {
                write!(f, "conflicting Claude evidence: {reason}")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(error) => Some(error),
            _ => None,
        }
    }
}

const APPLICATION_ID: i32 = 0x4155_4d31;
const SCHEMA_VERSION: i32 = 6;

const EVENT_COLUMNS: &str = "source, event_key, revision, occurred_at_ms, session, response, \
    raw_model, tokens, first_ingest_seq, price, charge, pricing_audit";

impl Ledger {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut db = Connection::open(path)?;
        catalog_store::prepare_schema(&mut db)?;
        Ok(Self { db })
    }

    #[cfg(unix)]
    pub(crate) fn from_checked_store(db: Connection) -> Self {
        Self { db }
    }

    #[cfg(unix)]
    pub(crate) fn open_isolated(path: &Path) -> Result<Self> {
        use rusqlite::OpenFlags;
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        catalog_store::prepare_schema(&mut db)?;
        Ok(Self { db })
    }

    /// Atomically commits a batch only at its expected cursor, without rewinding.
    /// State-dependent submissions must carry the source revision they were prepared from.
    pub fn commit(&self, batch: Batch<'_>) -> Result<()> {
        // Only the dedicated v6 writers may update the success watermark or
        // the reserved transcript checkpoint paired with a physical cursor.
        let reserved_checkpoint = matches!(batch.source, "antigravity_app" | "antigravity_ide")
            && batch.states.iter().any(|change| {
                matches!(change, IngestChange::SetBaseline { key, .. } if key.starts_with("@ag-v1:"))
            });
        if batch.source == "@sync-success-ms" || reserved_checkpoint {
            return Err(Error::PreviewConflict);
        }
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let actual = read_cursor(&tx, batch.source, batch.stream)?;
        if batch.from != actual {
            return Err(Error::CursorConflict {
                expected: batch.from,
                actual,
            });
        }
        if batch.through < batch.from {
            return Err(Error::CursorRewind {
                from: batch.from,
                through: batch.through,
            });
        }
        check_source_revision(&tx, &batch)?;
        let mut changed = batch.through != batch.from;
        if changed {
            tx.execute(
                "INSERT INTO ingest_cursors (source, stream, position) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (source, stream) DO UPDATE SET position = excluded.position",
                params![batch.source, batch.stream, batch.through.to_string()],
            )?;
        }
        for change in batch.states {
            changed |= write_state(&tx, batch.source, change)?;
        }
        let original_watermark = if batch.events.is_empty() {
            0
        } else {
            tx.query_row(
                "SELECT COALESCE(MAX(first_ingest_seq), 0) FROM usage_events",
                [],
                |row| row.get::<_, u64>(0),
            )?
        };
        let mut revised_history = false;
        let mut catalogs = CatalogSnapshots::default();
        for event in batch.events {
            match write_event(&tx, &mut catalogs, batch.source, event)? {
                EventWrite::Unchanged => {}
                EventWrite::Inserted => changed = true,
                EventWrite::Corrected(first_ingest_seq) => {
                    changed = true;
                    revised_history |= first_ingest_seq <= original_watermark;
                }
            }
        }
        if changed {
            record_revision(&tx, batch.source, revised_history)?;
        }
        Ok(tx.commit()?)
    }

    pub fn cursor(&self, source: &str, stream: &str) -> Result<u64> {
        Ok(read_cursor(&self.db, source, stream)?)
    }

    pub fn get(&self, source: &str, key: &str) -> Result<Option<Row>> {
        Ok(get_event(&self.db, source, key)?.map(|event| event.row))
    }

    /// Fills a missing estimate using the stored event, without replaying its input stream.
    pub fn backfill_price(&self, source: &str, key: &str) -> Result<bool> {
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let Some(stored) = get_event(&tx, source, key)? else {
            return Ok(false);
        };
        if stored.row.charge.is_some() {
            return Ok(false);
        }
        let pricing = select_pricing(
            &tx,
            &mut CatalogSnapshots::default(),
            PricingInput {
                source,
                key,
                raw_model: stored.row.raw_model.as_deref(),
                tokens: &stored.row.tokens,
                previous: Some(&stored),
                direct_offer: None,
            },
        )?;
        let Some(charge) = &pricing.charge else {
            return Ok(false);
        };
        write_pricing(
            &tx,
            source,
            key,
            pricing.price.as_ref(),
            charge,
            pricing.audit.as_ref(),
        )?;
        record_revision(&tx, source, true)?;
        tx.commit()?;
        Ok(true)
    }

    /// Trusted UTC event times in [start_ms, end_ms), newest first, then source and key.
    pub fn events_between(&self, start_ms: i64, end_ms: i64) -> Result<Vec<Row>> {
        let mut query = self.db.prepare(&format!(
            "SELECT {EVENT_COLUMNS} FROM usage_events WHERE occurred_at_ms >= ?1 AND occurred_at_ms < ?2 \
             ORDER BY occurred_at_ms DESC, source ASC, event_key ASC"
        ))?;
        Ok(query
            .query_map(params![start_ms, end_ms], read_event)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Also detect appends that leave frozen historical snapshots valid.
    #[cfg(all(debug_assertions, target_os = "macos"))]
    pub(crate) fn history_stamp(&self) -> Result<(u64, u64)> {
        Ok(self.db.query_row(
            "SELECT historical_revision, (SELECT COALESCE(MAX(first_ingest_seq),0) FROM usage_events)
             FROM ledger_meta WHERE singleton=1",
            [], |r| Ok((r.get(0)?,r.get(1)?))
        )?)
    }

    /// Advances once for a committed batch correction or a successful price backfill.
    pub fn historical_revision(&self) -> Result<u64> {
        Ok(self.db.query_row(
            "SELECT historical_revision FROM ledger_meta WHERE singleton = 1",
            [],
            |row| row.get(0),
        )?)
    }

    /// Read this before reading the cursor, events or state used to prepare a guarded batch.
    pub fn source_revision(&self, source: &str) -> Result<u64> {
        Ok(read_source_revision(&self.db, source)?)
    }

    pub fn baseline(&self, source: &str, key: &str) -> Result<Option<u64>> {
        Ok(self.db.query_row(
            "SELECT cumulative_output FROM ingest_baselines WHERE source = ?1 AND baseline_key = ?2",
            params![source, key],
            |row| decode(row, 0),
        ).optional()?)
    }

    pub fn pending(&self, source: &str, key: &str) -> Result<Option<Pending>> {
        Ok(read_pending(&self.db, source, key)?)
    }
}

fn read_pending(db: &Connection, source: &str, key: &str) -> rusqlite::Result<Option<Pending>> {
    db.query_row("SELECT cumulative_output, dependency_key FROM pending_ingest WHERE source = ?1 AND pending_key = ?2", params![source,key], |row| Ok(Pending { cumulative_output: decode(row,0)?, dependency_key: row.get(1)? })).optional()
}

fn record_revision(tx: &Transaction<'_>, source: &str, revised_history: bool) -> Result<()> {
    if revised_history {
        tx.execute(
            "UPDATE ledger_meta SET historical_revision = historical_revision + 1 WHERE singleton = 1",
            [],
        )?;
    }
    tx.execute(
        "INSERT INTO ingest_source_revisions (source, revision) VALUES (?1, 1) \
         ON CONFLICT (source) DO UPDATE SET revision = revision + 1",
        [source],
    )?;
    Ok(())
}

fn check_source_revision(tx: &Transaction<'_>, batch: &Batch<'_>) -> Result<()> {
    let mut expected = None;
    let mut has_mutations = false;
    for state in batch.states {
        match state {
            IngestChange::ExpectSourceRevision(revision) => {
                if expected.replace(*revision).is_some() {
                    return Err(Error::DuplicateSourceRevision);
                }
            }
            _ => has_mutations = true,
        }
    }
    if let Some(expected) = expected {
        let actual = read_source_revision(tx, batch.source)?;
        if expected != actual {
            return Err(Error::SourceRevisionConflict { expected, actual });
        }
    } else if has_mutations {
        return Err(Error::MissingSourceRevision);
    }
    Ok(())
}

fn read_source_revision(db: &Connection, source: &str) -> rusqlite::Result<u64> {
    Ok(db
        .query_row(
            "SELECT revision FROM ingest_source_revisions WHERE source = ?1",
            [source],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

fn read_cursor(db: &Connection, source: &str, stream: &str) -> rusqlite::Result<u64> {
    Ok(db
        .query_row(
            "SELECT position FROM ingest_cursors WHERE source = ?1 AND stream = ?2",
            params![source, stream],
            |row| decode(row, 0),
        )
        .optional()?
        .unwrap_or(0))
}

fn write_state(
    tx: &Transaction<'_>,
    source: &str,
    change: &IngestChange,
) -> rusqlite::Result<bool> {
    let affected = match change {
        IngestChange::ExpectSourceRevision(_) => 0,
        IngestChange::SetBaseline { key, cumulative_output } => tx.execute(
            "INSERT INTO ingest_baselines (source, baseline_key, cumulative_output) VALUES (?1, ?2, ?3) \
             ON CONFLICT (source, baseline_key) DO UPDATE SET cumulative_output = excluded.cumulative_output \
             WHERE ingest_baselines.cumulative_output != excluded.cumulative_output",
            params![source, key, cumulative_output.to_string()],
        )?,
        IngestChange::SetPending { key, cumulative_output, dependency_key } => tx.execute(
            "INSERT INTO pending_ingest (source, pending_key, cumulative_output, dependency_key) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT (source, pending_key) DO UPDATE SET cumulative_output = excluded.cumulative_output, \
             dependency_key = excluded.dependency_key WHERE pending_ingest.cumulative_output != excluded.cumulative_output \
             OR pending_ingest.dependency_key != excluded.dependency_key",
            params![source, key, cumulative_output.to_string(), dependency_key],
        )?,
        IngestChange::RemovePending { key } => tx.execute(
            "DELETE FROM pending_ingest WHERE source = ?1 AND pending_key = ?2",
            params![source, key],
        )?,
    };
    Ok(affected != 0)
}

enum EventWrite {
    Unchanged,
    Inserted,
    Corrected(u64),
}

#[derive(Default)]
struct EventPricing {
    price: Option<Price>,
    charge: Option<Charge>,
    audit: Option<PricingAudit>,
    displaced_direct_quote: Option<DirectQuote>,
}

impl EventPricing {
    fn estimate_catalog(
        mut audit: PricingAudit,
        tokens: &Tokens,
    ) -> std::result::Result<Self, String> {
        let (price, charge) = match &audit.decision {
            Decision::Priced { price, .. } => {
                let charge = price.estimate(tokens)?;
                (
                    (audit.frozen || charge.is_some()).then(|| price.clone()),
                    charge,
                )
            }
            Decision::Deleted { .. } | Decision::Missing => (None, None),
        };
        audit.frozen |= charge.is_some();
        Ok(Self {
            price,
            charge,
            audit: Some(audit),
            ..Self::default()
        })
    }

    fn estimate_direct(
        price: &Price,
        tokens: &Tokens,
        frozen: bool,
    ) -> std::result::Result<Self, String> {
        let charge = price.estimate(tokens)?;
        Ok(Self {
            price: (frozen || charge.is_some()).then(|| price.clone()),
            charge,
            ..Self::default()
        })
    }
}

struct PricingInput<'a> {
    source: &'a str,
    key: &'a str,
    raw_model: Option<&'a str>,
    tokens: &'a Tokens,
    previous: Option<&'a StoredEvent>,
    direct_offer: Option<&'a Price>,
}

fn select_pricing(
    db: &Connection,
    catalogs: &mut CatalogSnapshots,
    input: PricingInput<'_>,
) -> Result<EventPricing> {
    let PricingInput {
        source,
        key,
        raw_model,
        tokens,
        previous,
        direct_offer,
    } = input;
    let invalid = |reason| Error::InvalidEvent {
        key: key.into(),
        reason,
    };
    if let Some(stored) = previous {
        if let Some(audit) = stored
            .row
            .pricing_audit
            .as_ref()
            .filter(|audit| audit.frozen)
        {
            let mut audit = audit.clone();
            if stored.row.raw_model.as_deref() != raw_model {
                audit.decision = catalogs
                    .by_version(db, &audit.catalog_version)?
                    .resolve(source, raw_model);
            }
            return EventPricing::estimate_catalog(audit, tokens).map_err(invalid);
        }
        if let Some(quote) = stored.direct_quote() {
            if quote.raw_model.as_deref() == raw_model {
                return EventPricing::estimate_direct(&quote.price, tokens, true).map_err(invalid);
            }
            return Ok(EventPricing {
                displaced_direct_quote: Some(quote),
                ..EventPricing::default()
            });
        }
    }
    if let Some(catalog) = catalogs.active(db)? {
        return EventPricing::estimate_catalog(
            PricingAudit {
                catalog_version: catalog.version.clone(),
                decision: catalog.resolve(source, raw_model),
                frozen: false,
            },
            tokens,
        )
        .map_err(invalid);
    }
    if let Some(quote) = direct_offer {
        return EventPricing::estimate_direct(quote, tokens, false).map_err(invalid);
    }
    Ok(EventPricing::default())
}

fn write_pricing(
    tx: &Transaction<'_>,
    source: &str,
    key: &str,
    price: Option<&Price>,
    charge: &Charge,
    audit: Option<&PricingAudit>,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE usage_events SET price = ?3, charge = ?4, pricing_audit = ?5 WHERE source = ?1 AND event_key = ?2",
        params![
            source,
            key,
            price.map(encode).transpose()?,
            encode(charge)?,
            audit.map(encode).transpose()?,
        ],
    )?;
    Ok(())
}

#[derive(Default)]
struct CatalogSnapshots {
    active: Option<Option<Catalog>>,
    historical: BTreeMap<String, Catalog>,
}

impl CatalogSnapshots {
    fn active(&mut self, db: &Connection) -> Result<Option<&Catalog>> {
        if self.active.is_none() {
            self.active = Some(catalog_store::active(db)?);
        }
        Ok(self.active.as_ref().and_then(Option::as_ref))
    }

    fn by_version(&mut self, db: &Connection, version: &str) -> Result<&Catalog> {
        if let Some(Some(active)) = &self.active
            && active.version == version
        {
            return Ok(active);
        }
        match self.historical.entry(version.to_owned()) {
            Entry::Occupied(entry) => Ok(entry.into_mut()),
            Entry::Vacant(entry) => Ok(entry.insert(catalog_store::by_version(db, version)?)),
        }
    }
}

fn write_event(
    tx: &Transaction<'_>,
    catalogs: &mut CatalogSnapshots,
    source: &str,
    event: &Candidate,
) -> Result<EventWrite> {
    write_event_with_initial_pricing(tx, catalogs, source, event, None)
}

fn write_event_with_initial_pricing(
    tx: &Transaction<'_>,
    catalogs: &mut CatalogSnapshots,
    source: &str,
    event: &Candidate,
    initial_pricing: Option<EventPricing>,
) -> Result<EventWrite> {
    let previous = get_event(tx, source, &event.key)?;
    if initial_pricing.is_some() && previous.is_some() {
        return Err(Error::RevisionConflict {
            key: event.key.clone(),
            revision: event.revision,
        });
    }
    let invalid = |reason| Error::InvalidEvent {
        key: event.key.clone(),
        reason,
    };
    if previous
        .as_ref()
        .is_some_and(|stored| event.revision < stored.row.revision)
    {
        return Ok(EventWrite::Unchanged);
    }
    let tokens = event.tokens.normalized().map_err(invalid)?;
    let reported = ReportedMetadata {
        occurred_at_ms: event.occurred_at_ms,
        session: event.session.clone(),
        response: event.response.clone(),
        raw_model: event.raw_model.clone(),
    };
    if let Some(stored) = &previous {
        let row = &stored.row;
        if event.revision == row.revision {
            if tokens != row.tokens || reported != stored.metadata.reported {
                return Err(Error::RevisionConflict {
                    key: event.key.clone(),
                    revision: event.revision,
                });
            }
            if stored.metadata.displaced_direct_quote.is_none()
                && row.pricing_audit.is_none()
                && let (None, Some(quote)) = (&row.price, &event.price)
                && catalogs.active(tx)?.is_none()
                && let Some(charge) = quote.estimate(&tokens).map_err(invalid)?
            {
                write_pricing(tx, source, &event.key, Some(quote), &charge, None)?;
                return Ok(EventWrite::Corrected(row.first_ingest_seq));
            }
            return Ok(EventWrite::Unchanged);
        }
    }

    let raw_model = reported.raw_model.as_deref().or_else(|| {
        previous
            .as_ref()
            .and_then(|stored| stored.row.raw_model.as_deref())
    });
    let pricing = match initial_pricing {
        Some(pricing) => pricing,
        None => select_pricing(
            tx,
            catalogs,
            PricingInput {
                source,
                key: &event.key,
                raw_model,
                tokens: &tokens,
                previous: previous.as_ref(),
                direct_offer: event.price.as_ref(),
            },
        )?,
    };
    let metadata = EventMetadata {
        reported,
        displaced_direct_quote: pricing.displaced_direct_quote,
    };
    let fields = params![
        source,
        event.key,
        event.revision.to_string(),
        event.occurred_at_ms,
        event.session,
        event.response,
        event.raw_model,
        encode(&tokens)?,
        pricing.price.as_ref().map(encode).transpose()?,
        pricing.charge.as_ref().map(encode).transpose()?,
        encode(&metadata)?,
        pricing.audit.as_ref().map(encode).transpose()?,
    ];
    if let Some(stored) = previous {
        tx.execute(
            "UPDATE usage_events SET revision = ?3, occurred_at_ms = COALESCE(?4, occurred_at_ms), \
             session = COALESCE(?5, session), response = COALESCE(?6, response), \
             raw_model = COALESCE(?7, raw_model), tokens = ?8, price = ?9, charge = ?10, \
             reported_metadata = ?11, pricing_audit = ?12 WHERE source = ?1 AND event_key = ?2",
            fields,
        )?;
        Ok(EventWrite::Corrected(stored.row.first_ingest_seq))
    } else {
        tx.execute(
            "INSERT INTO usage_events (source, event_key, revision, occurred_at_ms, session, \
             response, raw_model, tokens, price, charge, reported_metadata, pricing_audit) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            fields,
        )?;
        Ok(EventWrite::Inserted)
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct ReportedMetadata {
    occurred_at_ms: Option<i64>,
    session: Option<String>,
    response: Option<String>,
    raw_model: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct DirectQuote {
    price: Price,
    raw_model: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct EventMetadata {
    #[serde(flatten)]
    reported: ReportedMetadata,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    displaced_direct_quote: Option<DirectQuote>,
}

struct StoredEvent {
    row: Row,
    metadata: EventMetadata,
}

impl StoredEvent {
    fn direct_quote(&self) -> Option<DirectQuote> {
        if self.row.pricing_audit.is_some() {
            return None;
        }
        self.metadata.displaced_direct_quote.clone().or_else(|| {
            self.row.price.clone().map(|price| DirectQuote {
                price,
                raw_model: self.row.raw_model.clone(),
            })
        })
    }
}

fn get_event(db: &Connection, source: &str, key: &str) -> rusqlite::Result<Option<StoredEvent>> {
    db.query_row(
        &format!("SELECT {EVENT_COLUMNS}, reported_metadata FROM usage_events WHERE source = ?1 AND event_key = ?2"),
        params![source, key],
        |row| Ok(StoredEvent { row: read_event(row)?, metadata: decode(row, 12)? }),
    )
    .optional()
}

fn read_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        source: row.get(0)?,
        key: row.get(1)?,
        revision: decode(row, 2)?,
        occurred_at_ms: row.get(3)?,
        session: row.get(4)?,
        response: row.get(5)?,
        raw_model: row.get(6)?,
        tokens: decode(row, 7)?,
        first_ingest_seq: row.get(8)?,
        price: decode_optional(row, 9)?,
        charge: decode_optional(row, 10)?,
        pricing_audit: decode_optional(row, 11)?,
    })
}

fn encode(value: &impl Serialize) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn decode<T: DeserializeOwned>(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<T> {
    decode_text(index, &row.get::<_, String>(index)?)
}

fn decode_optional<T: DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<T>> {
    row.get::<_, Option<String>>(index)?
        .map(|text| decode_text(index, &text))
        .transpose()
}

fn decode_text<T: DeserializeOwned>(index: usize, text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}
