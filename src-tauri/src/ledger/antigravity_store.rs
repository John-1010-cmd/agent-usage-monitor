//! Checkpoint and usage records are advanced in one writer transaction.
//! Antigravity has no cumulative measurements. In v6 the reserved @ag-v1:
//! baseline key stores just the file checkpoint, with a fixed zero sentinel.
//! It is excluded from metering coverage and is never used as usage evidence.
use super::{
    CatalogSnapshots, Effects, Error, Ledger, Result, encode, get_event, read_cursor,
    read_source_revision, record_revision, write_event,
};
use crate::{
    antigravity::{Batch, Stream},
    sync::Source,
};
use rusqlite::{Connection, Transaction, params};

fn prefix(stream: &str) -> String {
    // Length separates a stream from every longer stream with the same
    // initial characters. Stream validation excludes all SQLite GLOB syntax.
    format!("@ag-v1:{}:{stream}:", stream.len())
}

fn checkpoint(db: &Connection, source: &str, stream: &str) -> Result<Option<Stream>> {
    let position = read_cursor(db, source, stream)?;
    let prefix = prefix(stream);
    let mut query = db.prepare_cached(
        "SELECT baseline_key,cumulative_output FROM ingest_baselines
         WHERE source=?1 AND baseline_key GLOB ?2 LIMIT 2",
    )?;
    let mut rows = query.query(params![source, format!("{prefix}*")])?;
    let Some(row) = rows.next()? else {
        return if position == 0 {
            Ok(None)
        } else {
            Err(Error::PreviewConflict)
        };
    };
    let key: String = row.get(0)?;
    let value = key.strip_prefix(&prefix).ok_or(Error::PreviewConflict)?;
    let state: Stream = serde_json::from_str(value).map_err(|_| Error::PreviewConflict)?;
    if position == 0
        || state.file.offset != position
        || row.get::<_, String>(1)? != "0"
        || rows.next()?.is_some()
    {
        return Err(Error::PreviewConflict);
    }
    Ok(Some(state))
}

impl Ledger {
    pub(crate) fn antigravity_checkpoint(
        &self,
        source: Source,
        stream: &str,
    ) -> Result<Option<Stream>> {
        checkpoint(&self.db, source.name(), stream)
    }

    pub(super) fn apply_antigravity(
        tx: &Transaction<'_>,
        stream: &str,
        batch: Batch,
    ) -> Result<Effects> {
        let source = batch.source.name();
        let actual = read_source_revision(tx, source)?;
        if actual != batch.revision {
            return Err(Error::SourceRevisionConflict {
                expected: batch.revision,
                actual,
            });
        }
        let from = batch.previous.as_ref().map_or(0, |s| s.file.offset);
        if batch.events.is_empty()
            || batch.next.file.offset <= from
            || checkpoint(tx, source, stream)? != batch.previous
            || batch
                .previous
                .as_ref()
                .is_some_and(|s| s.conversation_id != batch.next.conversation_id)
        {
            return Err(Error::PreviewConflict);
        }
        let mut catalogs = CatalogSnapshots::default();
        let mut effects = Effects::default();
        for mut event in batch.events {
            if event.session.as_deref() != Some(batch.next.conversation_id.as_str())
                || event.response.as_ref() != Some(&event.key)
            {
                return Err(Error::PreviewConflict);
            }
            if let Some(prior) = get_event(tx, source, &event.key)? {
                let old = prior.row;
                let conflict = || Error::RevisionConflict {
                    key: old.key.clone(),
                    revision: old.revision,
                };
                if old.session != event.session
                    || old.response != event.response
                    || old.tokens.output != event.tokens.output
                    || !merge(&mut event.raw_model, &old.raw_model)
                    || !merge(&mut event.occurred_at_ms, &old.occurred_at_ms)
                    || !merge(&mut event.tokens.new_input, &old.tokens.new_input)
                    || !merge(&mut event.tokens.cache_read, &old.tokens.cache_read)
                    || !merge(&mut event.tokens.cache_write, &old.tokens.cache_write)
                    || !merge(&mut event.tokens.total_input, &old.tokens.total_input)
                {
                    return Err(conflict());
                }
                event.tokens = event.tokens.normalized().map_err(|_| conflict())?;
                event.tokens.known_total().map_err(|_| conflict())?;
                if event.raw_model == old.raw_model
                    && event.tokens == old.tokens
                    && event.occurred_at_ms == old.occurred_at_ms
                {
                    continue;
                }
                event.revision = old.revision.checked_add(1).ok_or_else(conflict)?;
            }
            effects.event(write_event(tx, &mut catalogs, source, &event)?);
        }
        let prefix = prefix(stream);
        if let Some(previous) = &batch.previous {
            let removed = tx.execute(
                "DELETE FROM ingest_baselines WHERE source=?1 AND baseline_key=?2",
                params![source, format!("{prefix}{}", encode(previous)?)],
            )?;
            if removed != 1 {
                return Err(Error::PreviewConflict);
            }
        }
        tx.execute(
            "INSERT INTO ingest_baselines(source,baseline_key,cumulative_output) VALUES(?1,?2,'0')",
            params![source, format!("{prefix}{}", encode(&batch.next)?)],
        )?;
        tx.execute(
            "INSERT INTO ingest_cursors(source,stream,position) VALUES(?1,?2,?3)
             ON CONFLICT(source,stream) DO UPDATE SET position=excluded.position",
            params![source, stream, batch.next.file.offset.to_string()],
        )?;
        record_revision(tx, source, effects.corrected != 0)?;
        Ok(effects)
    }
}

fn merge<T: Eq + Clone>(incoming: &mut Option<T>, prior: &Option<T>) -> bool {
    if incoming.is_none() {
        incoming.clone_from(prior);
    }
    prior.is_none() || incoming.as_ref() == prior.as_ref()
}
