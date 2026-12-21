use rusqlite::{
    Connection, Transaction, TransactionBehavior,
    backup::{Backup, StepResult},
};

use super::{Effects, Ledger, Result};
use crate::{codex, kimi, preview::Change};

#[derive(Clone)]
pub(crate) enum PreparedBatch {
    Antigravity(crate::antigravity::Batch),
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
    // Trusted proof may refer to many more members than there are input
    // lines. Count repeated references too, before cloning a frozen batch.
    fn coverage_members(&self) -> usize {
        match self {
            Self::Antigravity(_) => 0,
            Self::Kimi { facts, .. } => facts
                .iter()
                .map(|(_, fact)| match fact {
                    kimi::Fact::Closed { steps, .. } => steps.len(),
                    _ => 0,
                })
                .sum(),
            Self::Codex { facts, .. } => facts
                .iter()
                .map(|(_, fact)| match fact {
                    codex::Fact::Meter(meter) => match &meter.role {
                        codex::Role::Interval {
                            covered_responses: Some(ids),
                            ..
                        } => ids.len(),
                        _ => 0,
                    },
                    _ => 0,
                })
                .sum(),
        }
    }

    fn apply(
        self,
        tx: &Transaction<'_>,
        stream: &str,
        recent: Option<&mut crate::recent::Observation>,
    ) -> Result<(u64, Effects)> {
        match self {
            Self::Antigravity(batch) => {
                Ledger::apply_antigravity(tx, stream, batch).map(|effects| (0, effects))
            }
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

impl FileProjection<'_> {
    pub(crate) fn review(&self, facts: &crate::preview::review::Facts) -> Result<()> {
        use crate::preview::review::Facts;
        match facts {
            Facts::Kimi(steps) => super::kimi_store::review_steps(&self.0, steps),
            Facts::Codex(responses) => {
                super::codex_store::project_meters(&self.0, responses.clone()).map(|_| ())
            }
        }
    }
}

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
                    stage.reserve_members(batch.coverage_members())?;
                    stage.batches.push(batch.clone());
                }
                return batch.apply(&projection.0, stream, None);
            }
            (None, None) => (),
            _ => return Err(super::Error::PreviewConflict),
        }
        // For a time-limited grant wait for readers before the last expiry
        // check, even when using rollback journaling.
        let mode = if window.permit.is_some() {
            TransactionBehavior::Exclusive
        } else {
            TransactionBehavior::Immediate
        };
        let tx = Transaction::new_unchecked(&self.db, mode)?;
        crate::sync::Permit::check(window.permit)?;
        let result = batch.apply(&tx, stream, window.recent)?;
        crate::sync::Permit::check(window.permit)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn confirm_files(
        &self,
        epoch: PreviewEpoch,
        files: &mut [crate::preview::PreparedFile],
        changes: &[Change],
        mut check_age: impl FnMut() -> std::result::Result<(), crate::sync::Failure>,
    ) -> std::result::Result<(), crate::sync::Failure> {
        use crate::sync::{Failure, reason};
        let failed = |e| reason(kimi::SyncError::Ledger(e));
        // In rollback-journal mode, wait for readers before the age and file
        // checks. IMMEDIATE could otherwise block behind them inside COMMIT.
        // WAL already allows readers to coexist with a single exclusive writer.
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Exclusive)
            .map_err(|e| failed(e.into()))?;
        check_age()?;
        self.check_preview_epoch(&epoch).map_err(failed)?;
        for file in &mut *files {
            let mut effects = Effects::default();
            let mut flagged = 0;
            for batch in file.stage.batches.drain(..) {
                check_age()?;
                let (lines, written) = batch.apply(&tx, &file.stream, None).map_err(failed)?;
                effects += written;
                flagged += lines;
            }
            if effects != file.report.effects || flagged != file.report.flagged_lines {
                return Err(Failure::Conflict);
            }
        }
        // Keep expiry and cancellation responsive when many keys changed
        // indirectly, even if the import itself consisted of a single batch.
        for group in changes.chunks(kimi::wire_file::MAX_LINES) {
            check_age()?;
            for change in group {
                let row = change
                    .after
                    .as_ref()
                    .or(change.before.as_ref())
                    .ok_or(Failure::Conflict)?;
                if self.get(&row.source, &row.key).map_err(failed)? != change.after {
                    return Err(Failure::Conflict);
                }
            }
        }
        // Recheck after acquiring the writer lock, not before a potentially long wait.
        for file in &mut *files {
            check_age()?;
            file.verify()?;
        }
        for file in files {
            check_age()?;
            file.recheck_path()?;
        }
        check_age()?;
        tx.commit().map_err(|e| failed(e.into()))
    }
}

// data_version notices other connections only. Both counters are connection-local.
#[derive(PartialEq, Eq)]
pub(crate) struct PreviewEpoch {
    external: i64,
    local: u64,
}

impl PreviewEpoch {
    pub(super) fn read(db: &Connection) -> Result<Self> {
        Ok(Self {
            external: db.pragma_query_value(None, "data_version", |row| row.get(0))?,
            local: db.total_changes(),
        })
    }
}

impl Ledger {
    pub(crate) fn preview_copy(&self) -> Result<(Ledger, PreviewEpoch)> {
        self.copy_bounded(32)
    }

    /// Larger budgets are opt-in for the bounded multi-batch import path.
    pub(crate) fn import_copy(&self) -> Result<(Ledger, PreviewEpoch)> {
        let (copy, epoch) = self.copy_bounded(64)?;
        copy.limit_projection_storage(96, 8)?;
        Ok((copy, epoch))
    }

    fn copy_bounded(&self, source_mib: u64) -> Result<(Ledger, PreviewEpoch)> {
        // Read the size and copy pages within one source snapshot.
        let tx = self.db.unchecked_transaction()?;
        let epoch = PreviewEpoch::read(&tx)?;
        let pages: u64 = tx.pragma_query_value(None, "page_count", |r| r.get(0))?;
        let page_size: u64 = tx.pragma_query_value(None, "page_size", |r| r.get(0))?;
        if pages.saturating_mul(page_size) > source_mib * 1024 * 1024 {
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
        self.limit_projection_storage(48, 4)
    }

    fn limit_projection_storage(&self, main_mib: u64, temp_mib: u64) -> Result<()> {
        // Bound both the projected ledger and its separate, in-memory touched-key index.
        for (schema, mib) in [("main", main_mib), ("temp", temp_mib)] {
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
            Source::AntigravityApp | Source::AntigravityIde => return Ok(0),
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

#[cfg(test)]
mod tests {
    use super::Ledger;
    use crate::ledger::Error;

    fn max_bytes(ledger: &Ledger, schema: &str) -> u64 {
        let pragma = |name| {
            ledger
                .db
                .pragma_query_value(Some(schema), name, |row| row.get::<_, u64>(0))
                .unwrap()
        };
        pragma("page_size") * pragma("max_page_count")
    }

    #[test]
    fn import_copy_has_separate_limits_and_stays_at_the_reviewed_epoch() {
        const MIB: u64 = 1024 * 1024;
        let ledger = Ledger::open(":memory:").unwrap();
        let original_limit = max_bytes(&ledger, "main");
        let (small, _) = ledger.preview_copy().unwrap();
        small.limit_scan_storage().unwrap();
        assert_eq!(max_bytes(&small, "main"), 48 * MIB);
        assert_eq!(max_bytes(&small, "temp"), 4 * MIB);
        drop(small);

        // Each payload plus the ledger's own pages exceeds the respective
        // 32/64 MiB threshold. No fixture or on-disk copy is involved.
        ledger
            .db
            .execute("CREATE TABLE padding(data BLOB)", [])
            .unwrap();
        let grow = || {
            ledger
                .db
                .execute("INSERT INTO padding VALUES(zeroblob(?1))", [32 * MIB])
                .unwrap();
        };
        grow();
        assert!(matches!(ledger.preview_copy(), Err(Error::PreviewLimit)));
        let (copy, epoch) = ledger.import_copy().unwrap();
        assert_eq!(max_bytes(&copy, "main"), 96 * MIB);
        assert_eq!(max_bytes(&copy, "temp"), 8 * MIB);
        assert_eq!(max_bytes(&ledger, "main"), original_limit);
        ledger.check_preview_epoch(&epoch).unwrap();
        grow();
        assert!(matches!(
            ledger.check_preview_epoch(&epoch),
            Err(Error::PreviewConflict)
        ));
        assert_eq!(
            copy.db
                .query_row("SELECT count(*) FROM padding", [], |r| r.get::<_, u64>(0))
                .unwrap(),
            1
        );
        drop(copy);
        assert!(matches!(ledger.import_copy(), Err(Error::PreviewLimit)));
        assert!(ledger.db.is_autocommit());
    }
}
