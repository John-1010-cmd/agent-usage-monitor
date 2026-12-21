use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{
    Candidate, CatalogSnapshots, Effects, Error, IngestChange, Ledger, Result, decode, encode,
    read_cursor, read_source_revision, record_revision, write_event, write_state,
};
use crate::{
    codex::{Action, Continuity, Fact, Meter, Role, Stream, project},
    kimi::Checkpoint,
};

const SOURCE: &str = "codex";

impl Ledger {
    pub fn codex_gap_count(&self, stream: &str) -> Result<usize> {
        Ok(self.db.query_row(
            "SELECT COUNT(*) FROM codex_gaps WHERE stream=?1",
            [stream],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn codex_checkpoint(&self, stream: &str) -> Result<Option<Stream>> {
        Ok(checkpoint(&self.db, stream)?)
    }

    pub(super) fn apply_codex(
        tx: &Transaction<'_>,
        stream: &str,
        expected_revision: u64,
        previous: Option<&Stream>,
        next: &Stream,
        facts: Vec<(String, Fact)>,
        gaps: Vec<(u64, &'static str)>,
    ) -> Result<Effects> {
        let actual = read_source_revision(tx, SOURCE)?;
        if actual != expected_revision {
            return Err(Error::SourceRevisionConflict {
                expected: expected_revision,
                actual,
            });
        }
        let from = previous.map_or(0, |s| s.file.offset);
        let actual = read_cursor(tx, SOURCE, stream)?;
        if actual != from {
            return Err(Error::CursorConflict {
                expected: from,
                actual,
            });
        }
        if checkpoint(tx, stream)?.as_ref() != previous || next.file.offset <= from {
            return Err(Error::CodexConflict("file checkpoint changed"));
        }
        let mut effects = project_meters(tx, facts)?;
        let position = next.file.offset.to_string();
        for (offset, reason) in gaps {
            effects.isolated_added += tx.execute(
                "INSERT INTO codex_gaps(stream,position,reason) VALUES (?1,?2,?3)",
                params![stream, offset.to_string(), reason],
            )? as u128;
        }
        tx.execute("INSERT INTO codex_checkpoints(stream,position,stamp,thread,segment) VALUES (?1,?2,?3,?4,?5) \
            ON CONFLICT(stream) DO UPDATE SET position=excluded.position, stamp=excluded.stamp, thread=excluded.thread, segment=excluded.segment", params![stream, position, next.file.stamp, next.thread, next.segment])?;
        tx.execute(
            "INSERT INTO ingest_cursors(source,stream,position) VALUES (?1,?2,?3) \
            ON CONFLICT(source,stream) DO UPDATE SET position=excluded.position",
            params![SOURCE, stream, position],
        )?;
        record_revision(tx, SOURCE, effects.corrected != 0)?;
        Ok(effects)
    }
}

pub(super) fn project_meters(tx: &Transaction<'_>, facts: Vec<(String, Fact)>) -> Result<Effects> {
    // Preserve the projection before the first change, not an intermediate form in this batch.
    let mut affected = BTreeMap::new();
    for (key, fact) in facts {
        let (fact, prior) = if let Some(stored) = read_fact(tx, &key)? {
            let merged = stored
                .merge(fact)
                .ok_or(Error::CodexConflict("identity has different evidence"))?;
            if merged == stored {
                continue;
            }
            let prior = match stored {
                Fact::Meter(meter) if meter.role == Role::Response => Some(meter),
                _ => None,
            };
            (merged, prior)
        } else {
            (fact, None)
        };
        tx.execute(
                "INSERT INTO codex_facts(fact_key,state) VALUES (?1,?2) ON CONFLICT(fact_key) DO UPDATE SET state=excluded.state",
                params![key, encode(&fact)?],
            )?;
        for prerequisite in fact.prerequisites() {
            tx.execute(
                    "INSERT INTO codex_dependencies(prerequisite,dependent) VALUES (?1,?2) ON CONFLICT DO NOTHING",
                    params![prerequisite, key],
                )?;
        }
        let mut stmt =
            tx.prepare_cached("SELECT dependent FROM codex_dependencies WHERE prerequisite=?1")?;
        for found in stmt.query_map([&key], |r| r.get(0))? {
            affected.entry(found?).or_insert(None);
        }
        affected.entry(key).or_insert(prior);
    }
    let mut catalogs = CatalogSnapshots::default();
    let mut effects = Effects::default();
    for (key, prior) in affected {
        apply(tx, &mut catalogs, &key, prior.as_ref(), &mut effects)?;
    }
    Ok(effects)
}

fn checkpoint(db: &Connection, stream: &str) -> rusqlite::Result<Option<Stream>> {
    db.query_row(
        "SELECT position,stamp,thread,segment FROM codex_checkpoints WHERE stream=?1",
        [stream],
        |r| {
            Ok(Stream {
                file: Checkpoint {
                    offset: decode(r, 0)?,
                    stamp: r.get(1)?,
                },
                thread: r.get(2)?,
                segment: r.get(3)?,
            })
        },
    )
    .optional()
}

fn read_fact(db: &Connection, key: &str) -> rusqlite::Result<Option<Fact>> {
    db.query_row(
        "SELECT state FROM codex_facts WHERE fact_key=?1",
        [key],
        |r| decode(r, 0),
    )
    .optional()
}

fn apply(
    tx: &Transaction<'_>,
    catalogs: &mut CatalogSnapshots,
    key: &str,
    prior: Option<&Meter>,
    effects: &mut Effects,
) -> Result<()> {
    let fact = read_fact(tx, key)?.ok_or(Error::CodexConflict("missing observation"))?;
    let Fact::Meter(meter) = &fact else {
        return Ok(());
    };
    let mut inputs = BTreeMap::new();
    for dep in fact.prerequisites() {
        if let Some(data) = read_fact(tx, dep)? {
            inputs.insert(dep.into(), data);
        }
    }
    if let Role::Interval {
        baseline,
        continuity: Continuity::Boundaries { .. },
        ..
    } = &meter.role
        && let Some(Fact::Meter(start)) = inputs.get(baseline)
        && let Some(Fact::Fork { parent }) = read_fact(tx, &Fact::fork_key(&meter.thread))?
        && parent != start.thread
    {
        return Err(Error::CodexConflict("inconsistent parent boundary"));
    }
    let counter = matches!(meter.role, Role::Checkpoint | Role::Interval { .. });
    if counter {
        write_state(
            tx,
            SOURCE,
            &IngestChange::SetBaseline {
                key: key.into(),
                cumulative_output: meter.output,
            },
        )?;
    }
    let dependency = match project(key, meter, &inputs) {
        Action::Book { output, response } => {
            let tokens = meter.tokens(output);
            let mut event = Candidate {
                key: key.into(),
                revision: 1,
                occurred_at_ms: meter.occurred_at_ms,
                session: Some(meter.thread.clone()),
                response: response.then(|| key.into()),
                raw_model: meter.model.clone(),
                tokens,
                ..Candidate::default()
            };
            let existing = super::get_event(tx, SOURCE, key)?;
            if let Some(old) = prior {
                let stored = existing
                    .as_ref()
                    .ok_or(Error::CodexConflict("missing prior response"))?;
                let row = &stored.row;
                if row.session.as_deref() != Some(old.thread.as_str())
                    || row.response.as_deref() != Some(key)
                    || row.tokens != old.tokens(old.output)
                    || row.raw_model != old.model
                    || row.occurred_at_ms != old.occurred_at_ms
                {
                    return Err(Error::CodexConflict("prior response changed"));
                }
                let changed = row.tokens != event.tokens
                    || row.raw_model != event.raw_model
                    || row.occurred_at_ms != event.occurred_at_ms;
                event.revision = row
                    .revision
                    .checked_add(u64::from(changed))
                    .ok_or(Error::CodexConflict("revision overflow"))?;
            } else if existing.is_some_and(|stored| stored.row.revision != event.revision) {
                return Err(Error::CodexConflict(
                    "existing event has a different revision",
                ));
            }
            effects.event(write_event(tx, catalogs, SOURCE, &event)?);
            None
        }
        Action::Hold(dependency_key) => Some(dependency_key),
        Action::CoverageGap => Some("coverage_gap".into()),
        Action::CounterRollback => Some("counter_rollback".into()),
        Action::NoEntry => None,
    };
    if let Some(dependency_key) = dependency {
        let existed = super::read_pending(tx, SOURCE, key)?.is_some();
        let change = IngestChange::SetPending {
            key: key.into(),
            cumulative_output: meter.output,
            dependency_key,
        };
        if write_state(tx, SOURCE, &change)? {
            effects.pending_transition(existed, true);
        }
    } else if write_state(tx, SOURCE, &IngestChange::RemovePending { key: key.into() })? {
        effects.pending_resolved += 1;
    }
    Ok(())
}
