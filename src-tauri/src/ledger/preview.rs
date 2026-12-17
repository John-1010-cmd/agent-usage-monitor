use rusqlite::{
    Connection, Transaction, TransactionBehavior,
    backup::{Backup, StepResult},
};

use super::{Effects, Ledger, Result};
use crate::{codex, kimi, preview::Change};

#[derive(Clone)]
pub(crate) enum PreparedBatch {
    Kimi {
        revision: u64,
        previous: Option<kimi::Checkpoint>,
        next: kimi::Checkpoint,
        facts: Vec<(u64, kimi::Fact)>,
    },
    Codex {
        revision: u64,
        previous: Option<codex::Stream>,
        next: codex::Stream,
        facts: Vec<(String, codex::Fact)>,
        gaps: Vec<(u64, &'static str)>,
    },
}

impl PreparedBatch {
    fn apply(
        self,
        tx: &Transaction<'_>,
        stream: &str,
        recent: Option<&mut crate::recent::Observation>,
    ) -> Result<(u64, Effects)> {
        match self {
            Self::Kimi {
                revision,
                previous,
                next,
                facts,
            } => Ledger::apply_kimi(
                tx,
                stream,
                revision,
                previous.as_ref(),
                &next,
                &facts,
                recent,
            ),
            Self::Codex {
                revision,
                previous,
                next,
                facts,
                gaps,
            } => {
                let flagged = gaps.len() as u64;
                let effects = Ledger::apply_codex(
                    tx,
                    stream,
                    revision,
                    previous.as_ref(),
                    &next,
                    facts,
                    gaps,
                )?;
                Ok((flagged, effects))
            }
        }
    }
}

pub(crate) struct FileProjection<'a>(Transaction<'a>);

impl Ledger {
    /// The file's batches share a transaction on the memory copy. Previously accepted files
    /// remain visible; a rejected file must leave neither facts nor touched keys behind.
    pub(crate) fn project_file<T>(
        &self,
        read: impl FnOnce(&FileProjection<'_>) -> std::result::Result<T, crate::sync::Failure>,
    ) -> std::result::Result<T, crate::sync::Failure> {
        let failed = |e| crate::sync::reason(kimi::SyncError::Ledger(super::Error::Sqlite(e)));
        let projection = FileProjection(self.db.unchecked_transaction().map_err(failed)?);
        let result = read(&projection);
        if result.is_ok() {
            projection.0.commit().map_err(failed)?;
        } else if !self.db.is_autocommit() {
            projection.0.rollback().map_err(failed)?;
        }
        result
    }

    pub(crate) fn commit_file_batch(
        &self,
        stream: &str,
        batch: PreparedBatch,
        window: kimi::wire_file::Window<'_>,
    ) -> Result<(u64, Effects)> {
        match (window.stage, window.projection) {
            (Some(stage), Some(projection)) => {
                if !stage.is_scan() {
                    stage.batches.push(batch.clone());
                }
                return batch.apply(&projection.0, stream, None);
            }
            (None, None) => (),
            _ => return Err(super::Error::PreviewConflict),
        }
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let result = batch.apply(&tx, stream, window.recent)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn confirm_file(
        &self,
        epoch: PreviewEpoch,
        stream: &str,
        mut stage: kimi::wire_file::Stage,
        report: &crate::sync::FileReport,
        changes: &[Change],
    ) -> std::result::Result<bool, crate::sync::Failure> {
        use crate::sync::{Failure, reason};
        let failed = |e| reason(kimi::SyncError::Ledger(e));
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(|e| failed(e.into()))?;
        self.check_preview_epoch(&epoch).map_err(failed)?;
        let mut effects = Effects::default();
        let mut flagged = 0;
        for batch in stage.batches.drain(..) {
            let (lines, written) = batch.apply(&tx, stream, None).map_err(failed)?;
            effects += written;
            flagged += lines;
        }
        if effects != report.effects || flagged != report.flagged_lines {
            return Err(Failure::Conflict);
        }
        for change in changes {
            let row = change
                .after
                .as_ref()
                .or(change.before.as_ref())
                .ok_or(Failure::Conflict)?;
            if self.get(&row.source, &row.key).map_err(failed)? != change.after {
                return Err(Failure::Conflict);
            }
        }
        // Recheck after acquiring the writer lock, not before a potentially long wait.
        let appended = stage.has_appends().map_err(reason)?;
        tx.commit().map_err(|e| failed(e.into()))?;
        Ok(appended)
    }
}

// data_version notices other connections only. Both counters are connection-local.
#[derive(PartialEq, Eq)]
pub(crate) struct PreviewEpoch {
    external: i64,
    local: u64,
}

impl PreviewEpoch {
    fn read(db: &Connection) -> Result<Self> {
        Ok(Self {
            external: db.pragma_query_value(None, "data_version", |row| row.get(0))?,
            local: db.total_changes(),
        })
    }
}

impl Ledger {
    pub(crate) fn preview_copy(&self) -> Result<(Ledger, PreviewEpoch)> {
        let tx = self.db.unchecked_transaction()?;
        let epoch = PreviewEpoch::read(&tx)?;
        let pages: u64 = tx.pragma_query_value(None, "page_count", |r| r.get(0))?;
        let page_size: u64 = tx.pragma_query_value(None, "page_size", |r| r.get(0))?;
        if pages.saturating_mul(page_size) > 32 * 1024 * 1024 {
            return Err(super::Error::PreviewLimit);
        }
        let mut db = Connection::open_in_memory()?;
        db.pragma_update(None, "temp_store", "MEMORY")?;
        db.pragma_update(None, "page_size", page_size)?;
        let step = Backup::new(&tx, &mut db)?.step(-1)?;
        if !matches!(step, StepResult::Done) {
            return Err(super::Error::PreviewConflict);
        }
        tx.commit()?;
        // Only the memory copy tracks touched identities, including indirect corrections
        // and retired fallbacks. No scan or materialization of unrelated history rows.
        db.execute_batch(
            "CREATE TEMP TABLE touched(source TEXT, event_key TEXT, PRIMARY KEY(source,event_key)) WITHOUT ROWID;
             CREATE TEMP TRIGGER inserted AFTER INSERT ON main.usage_events BEGIN
                INSERT INTO touched VALUES(NEW.source, NEW.event_key) ON CONFLICT DO NOTHING; END;
             CREATE TEMP TRIGGER corrected AFTER UPDATE ON main.usage_events BEGIN
                INSERT INTO touched VALUES(NEW.source, NEW.event_key) ON CONFLICT DO NOTHING; END;
             CREATE TEMP TRIGGER retired AFTER DELETE ON main.usage_events BEGIN
                INSERT INTO touched VALUES(OLD.source, OLD.event_key) ON CONFLICT DO NOTHING; END;"
        )?;
        Ok((Ledger { db }, epoch))
    }

    pub(crate) fn limit_scan_storage(&self) -> Result<()> {
        // Bound both the projected ledger and its separate, in-memory touched-key index.
        for (schema, mib) in [("main", 48_u64), ("temp", 4)] {
            let size: u64 = self
                .db
                .pragma_query_value(Some(schema), "page_size", |r| r.get(0))?;
            let limit = mib * 1024 * 1024 / size;
            let actual: u64 =
                self.db
                    .pragma_update_and_check(Some(schema), "max_page_count", limit, |r| r.get(0))?;
            if actual > limit {
                return Err(super::Error::PreviewLimit);
            }
        }
        Ok(())
    }

    pub(crate) fn preview_pending(&self, source: crate::sync::Source) -> Result<u64> {
        use crate::sync::Source;
        let sql = match source {
            Source::Kimi => {
                "SELECT count(*) FROM kimi_steps WHERE terminal IS NOT NULL AND booked_seq IS NULL"
            }
            Source::Codex => "SELECT count(*) FROM pending_ingest WHERE source='codex'",
            Source::Claude => unreachable!("unsupported source for a file preview"),
        };
        Ok(self.db.query_row(sql, [], |row| row.get(0))?)
    }

    pub(crate) fn check_preview_epoch(&self, epoch: &PreviewEpoch) -> Result<()> {
        if PreviewEpoch::read(&self.db)? != *epoch {
            return Err(super::Error::PreviewConflict);
        }
        Ok(())
    }

    pub(crate) fn preview_changes(
        &self,
        copy: &Ledger,
        epoch: &PreviewEpoch,
        source: &str,
    ) -> Result<Vec<Change>> {
        let mut changes = Vec::new();
        self.visit_preview_changes(copy, epoch, source, |change| {
            changes.push(change);
            Ok(())
        })?;
        Ok(changes)
    }

    pub(crate) fn visit_preview_changes(
        &self,
        copy: &Ledger,
        epoch: &PreviewEpoch,
        source: &str,
        mut visit: impl FnMut(Change) -> Result<()>,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        self.check_preview_epoch(epoch)?;
        let mut query = copy
            .db
            .prepare("SELECT event_key FROM temp.touched WHERE source=?1 ORDER BY event_key")?;
        for key in query.query_map([source], |row| row.get::<_, String>(0))? {
            let key = key?;
            let before = self.get(source, &key)?;
            let after = copy.get(source, &key)?;
            if before != after {
                visit(Change { before, after })?;
            }
        }
        Ok(tx.commit()?)
    }
}
