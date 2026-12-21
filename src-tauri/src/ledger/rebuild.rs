//! Rebuild only Codex in a new, private candidate at a reviewed backup point.
//! The replay starts with no prior cursors or event data. No live writer,
//! automatic directory discovery, WebView command or cutover is involved.
use super::{
    Candidate, CatalogSnapshots, EVENT_COLUMNS, Ledger, PreviewEpoch, Row, decode, get_event,
    maintenance::{Error, Report, RestorePreview, check_override, inspect},
    read_event, record_revision, write_event,
};
use crate::{
    catalog::Catalog,
    codex::Fact,
    discovery::{Area, Candidate as Input, Directory, Discovery, Evidence},
    local_store::Store,
    preview::{MAX_IMPORT_FILES, PreparedFile, ScanProgress},
    sync::{Failure, Outcome, Source, Status},
};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior, params_from_iter, types::Value,
};
use std::{
    ops::ControlFlow,
    path::Path,
    time::{Duration, Instant, SystemTime},
};

type Result<T> = std::result::Result<T, Error>;
const SOURCE: &str = "codex";
const TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Default, Eq, PartialEq)]
pub struct Difference {
    pub files: usize,
    pub frozen_bytes: u64,
    /// Old events with exactly the same identity and usage.
    pub matched: u64,
    pub corrected: u64,
    pub added: u64,
    pub estimated_after: u64,
}

pub struct RebuildPreview<'a> {
    restore: RestorePreview<'a>,
    copy: Ledger,
    inputs: Vec<PreparedFile>,
    difference: Difference,
    created: Instant,
    wall: SystemTime,
    current: Option<Current<'a>>,
}

struct Current<'a> {
    store: &'a Store,
    epoch: PreviewEpoch,
}

impl Current<'_> {
    fn recheck(&self, prices: Option<&str>) -> Result<()> {
        self.store
            .ledger()?
            .check_preview_epoch(&self.epoch)
            .map_err(|_| Error::Changed)?;
        check_override(&self.store.directory(), prices)
    }
}

impl RebuildPreview<'_> {
    pub fn baseline(&self) -> &Report {
        self.restore.report()
    }

    pub fn difference(&self) -> &Difference {
        &self.difference
    }

    /// Single use after explicit confirmation. The original backup and any
    /// subsequent writes to the live ledger remain untouched.
    pub fn build_into(self, new_candidate_dir: &Path) -> Result<Report> {
        let Self {
            restore,
            copy,
            inputs,
            created,
            wall,
            current,
            ..
        } = self;
        // For a current-store rebuild, pin all writers from the generation
        // check until publication. This transaction never modifies the source.
        let expected = restore.report().override_sha256.clone();
        let _barrier = if let Some(guard) = &current {
            let tx = Transaction::new_unchecked(
                &guard.store.ledger()?.db,
                TransactionBehavior::Immediate,
            )?;
            guard.recheck(expected.as_deref())?;
            Some(tx)
        } else {
            None
        };
        restore.publish_codex(new_candidate_dir, &copy, || {
            let fresh = || created.elapsed() < TTL && wall.elapsed().is_ok_and(|age| age < TTL);
            if !fresh() {
                return Err(Error::Input(Failure::PreviewExpired));
            }
            check_inputs(&inputs)?;
            if let Some(guard) = &current {
                guard.recheck(expected.as_deref())?;
            }
            if !fresh() {
                return Err(Error::Input(Failure::PreviewExpired));
            }
            Ok(())
        })
    }
}

/// Start from a fresh backup of a private, exclusively owned store. Unlike
/// an explicit historical restoration, refuse even a non-Codex write that
/// would make the resulting candidate stale. Never replace the source.
pub fn prepare_current<'a, 'e>(
    store: &'a Store,
    new_backup_dir: &'a Path,
    base: &'a Catalog,
    selection: &Discovery,
    evidence: impl FnMut(&Input) -> Option<Evidence<'e>>,
    progress: impl FnMut(usize, ScanProgress) -> ControlFlow<()>,
) -> Result<RebuildPreview<'a>> {
    let epoch = PreviewEpoch::read(&store.ledger()?.db).map_err(|_| Error::Storage)?;
    let guard = Current { store, epoch };
    let saved = store.backup(new_backup_dir, base)?;
    let restore = inspect(new_backup_dir, base)?;
    if &saved != restore.report() {
        return Err(Error::Changed);
    }
    guard.recheck(saved.override_sha256.as_deref())?;
    let mut plan = preview(restore, selection, evidence, progress)?;
    guard.recheck(saved.override_sha256.as_deref())?;
    plan.current = Some(guard);
    Ok(plan)
}

fn check_inputs(inputs: &[PreparedFile]) -> Result<()> {
    for file in inputs {
        if file.report.outcome != Outcome::ReadThrough
            || file.report.flagged_lines != 0
            || file.report.confirmed_lines == 0
            || file.stage.has_appends().map_err(|_| Error::Changed)?
        {
            return Err(Error::Changed);
        }
    }
    for file in inputs {
        if file.stage.recheck_path().map_err(|_| Error::Changed)? {
            return Err(Error::Changed);
        }
    }
    Ok(())
}

/// Exactly one complete bounded Codex selection. File evidence is supplied
/// by the trusted caller. Missing proof is never replaced by a guess.
pub fn preview<'a, 'e>(
    restore: RestorePreview<'a>,
    selection: &Discovery,
    evidence: impl FnMut(&Input) -> Option<Evidence<'e>>,
    progress: impl FnMut(usize, ScanProgress) -> ControlFlow<()>,
) -> Result<RebuildPreview<'a>> {
    let (copy, inputs, difference) =
        project(|| restore.projection(), selection, evidence, progress)?;
    Ok(RebuildPreview {
        restore,
        copy,
        inputs,
        difference,
        created: Instant::now(),
        wall: SystemTime::now(),
        current: None,
    })
}

/// Exercise exactly the same replay and coverage checks without publishing
/// a backup or candidate. Confirmation must still run prepare_current.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn rehearse_current<'e>(
    store: &Store,
    selection: &Discovery,
    evidence: impl FnMut(&Input) -> Option<Evidence<'e>>,
    progress: impl FnMut(usize, ScanProgress) -> ControlFlow<()>,
) -> Result<Difference> {
    let (_, _, difference) = project(
        || {
            store
                .ledger()?
                .import_copy()
                .map(|(copy, _)| copy)
                .map_err(|_| Error::Storage)
        },
        selection,
        evidence,
        progress,
    )?;
    Ok(difference)
}

fn project<'e>(
    projection: impl FnOnce() -> Result<Ledger>,
    selection: &Discovery,
    evidence: impl FnMut(&Input) -> Option<Evidence<'e>>,
    progress: impl FnMut(usize, ScanProgress) -> ControlFlow<()>,
) -> Result<(Ledger, Vec<PreparedFile>, Difference)> {
    if selection.status(Source::Codex) != Status::ReadThrough
        || selection.kimi != Directory::NotSelected
        || selection
            .files()
            .iter()
            .any(|input| !matches!(input.area(), Area::Sessions | Area::Archive))
        || selection.files().is_empty()
    {
        return Err(Error::Input(Failure::InvalidSelection));
    }
    let groups = selection
        .import_groups(MAX_IMPORT_FILES)
        .map_err(Error::Input)?;
    let [group] = groups.as_slice() else {
        return Err(Error::Input(Failure::PreviewLimit));
    };
    let replay = Ledger::open(":memory:").map_err(|_| Error::Storage)?;
    let plan = group
        .plan(&replay, evidence, progress)
        .map_err(Error::Input)?;
    if plan
        .totals(Source::Codex)
        .is_none_or(|totals| totals.source_pending != 0)
        || plan.reports().any(|(source, report)| {
            source != Source::Codex
                || report.flagged_lines != 0
                || report.outcome != Outcome::ReadThrough
        })
    {
        return Err(Error::Conflict);
    }
    let inputs = plan.commit_rehearsal().map_err(Error::Input)?;
    let copy = projection()?;
    let tx = copy.db.unchecked_transaction()?;
    check_facts(&tx, &replay.db)?;
    let mut difference = Difference {
        files: inputs.len(),
        frozen_bytes: group.frozen_bytes(),
        ..Difference::default()
    };
    project_events(&tx, &replay.db, &mut difference)?;
    replace_state(&tx, &replay.db)?;
    record_revision(&tx, SOURCE, true).map_err(|_| Error::Storage)?;
    tx.commit()?;
    check_inputs(&inputs)?;
    Ok((copy, inputs, difference))
}

fn fact(db: &Connection, key: &str) -> Result<Option<Fact>> {
    Ok(db
        .prepare_cached("SELECT state FROM codex_facts WHERE fact_key=?1")?
        .query_row([key], |r| decode(r, 0))
        .optional()?)
}

fn check_facts(old: &Connection, new: &Connection) -> Result<()> {
    // Old unidentifiable gaps cannot be proved covered by a fresh event
    // list. A rebuild must never turn such gaps into a clean coverage claim.
    if old
        .prepare("SELECT 1 FROM codex_gaps LIMIT 1")?
        .exists([])?
    {
        return Err(Error::Conflict);
    }
    // Do not retire an old observation simply because it had never generated
    // a billable row. Enrichment is directional and cannot lose known fields.
    let mut stmt = old.prepare("SELECT fact_key, state FROM codex_facts")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let before: Fact = decode(row, 1)?;
        let after = fact(new, &row.get::<_, String>(0)?)?.ok_or(Error::Conflict)?;
        if before.merge(after.clone()) != Some(after) {
            return Err(Error::Conflict);
        }
    }
    let mut stmt = old.prepare(
        "SELECT baseline_key FROM ingest_baselines WHERE source='codex'
         UNION ALL SELECT pending_key FROM pending_ingest WHERE source='codex'",
    )?;
    for key in stmt.query_map([], |row| row.get::<_, String>(0))? {
        let key = key?;
        if fact(old, &key)?.is_none() || fact(new, &key)?.is_none() {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}

fn same_usage(old: &Row, new: &Row) -> bool {
    old.session == new.session
        && old.response == new.response
        && old.tokens == new.tokens
        && old.raw_model == new.raw_model
        && old.occurred_at_ms == new.occurred_at_ms
}

fn project_events(tx: &Transaction<'_>, replay: &Connection, diff: &mut Difference) -> Result<()> {
    let old_count: u64 = tx.query_row(
        "SELECT count(*) FROM usage_events WHERE source='codex'",
        [],
        |r| r.get(0),
    )?;
    let mut catalogs = CatalogSnapshots::default();
    let mut stmt = replay.prepare(&format!(
        "SELECT {EVENT_COLUMNS} FROM usage_events WHERE source='codex' ORDER BY first_ingest_seq"
    ))?;
    for row in stmt.query_map([], read_event)? {
        let row = row?;
        let revision = match get_event(tx, SOURCE, &row.key)? {
            None => {
                diff.added += 1;
                1
            }
            Some(previous) if same_usage(&previous.row, &row) => {
                diff.matched += 1;
                continue;
            }
            Some(previous) => {
                // An actual change needs corroboration by a stronger response
                // fact. A matching event key on its own is insufficient.
                let old = previous.row;
                let Some(Fact::Meter(meter)) = fact(tx, &row.key)? else {
                    return Err(Error::Conflict);
                };
                if old.response.as_ref() != Some(&row.key)
                    || old.response != row.response
                    || old.session != row.session
                    || old.session.as_ref() != Some(&meter.thread)
                    || old.raw_model != meter.model
                    || old.occurred_at_ms != meter.occurred_at_ms
                    || old.tokens != meter.tokens(meter.output)
                    || meter.role != crate::codex::Role::Response
                {
                    return Err(Error::Conflict);
                }
                diff.corrected += 1;
                old.revision.checked_add(1).ok_or(Error::Conflict)?
            }
        };
        // Use the normal pricing path, including the old frozen quote and
        // multiplier on corrections. Never copy the empty replay's price.
        write_event(
            tx,
            &mut catalogs,
            SOURCE,
            &Candidate {
                key: row.key,
                revision,
                occurred_at_ms: row.occurred_at_ms,
                session: row.session,
                response: row.response,
                raw_model: row.raw_model,
                tokens: row.tokens,
                price: None,
            },
        )
        .map_err(|_| Error::Conflict)?;
    }
    if diff.matched + diff.corrected != old_count || old_count + diff.added == 0 {
        return Err(Error::Conflict);
    }
    diff.estimated_after = tx.query_row(
        "SELECT count(*) FROM usage_events WHERE source='codex' AND charge IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    Ok(())
}

fn replace_state(tx: &Transaction<'_>, replay: &Connection) -> Result<()> {
    // Both databases have the exact same checked v6 schema. Only these
    // compile-time table names are interpolated. Stream one row at a time.
    for (table, scope) in [
        ("codex_dependencies", ""),
        ("codex_facts", ""),
        ("codex_checkpoints", ""),
        ("codex_gaps", ""),
        ("ingest_cursors", " WHERE source='codex'"),
        ("ingest_baselines", " WHERE source='codex'"),
        ("pending_ingest", " WHERE source='codex'"),
    ] {
        tx.execute(&format!("DELETE FROM {table}{scope}"), [])?;
        let mut read = replay.prepare(&format!("SELECT * FROM {table}{scope}"))?;
        let width = read.column_count();
        let marks = vec!["?"; width].join(",");
        let mut insert = tx.prepare(&format!("INSERT INTO {table} VALUES({marks})"))?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let values = (0..width)
                .map(|i| row.get::<_, Value>(i))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            insert.execute(params_from_iter(values))?;
        }
    }
    tx.execute("DELETE FROM sync_source_success WHERE source='codex'", [])?;
    Ok(())
}
