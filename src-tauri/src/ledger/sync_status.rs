use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::{Ledger, Result};
use crate::{
    dashboard::LastSuccessMs,
    sync::{Permit, Source},
};

fn last_success(db: &rusqlite::Connection, source: Source) -> rusqlite::Result<Option<i64>> {
    // The v6 sync_source_success CHECK names only the original clients.
    // A reserved metadata namespace keeps time watermarks separate from
    // physical file offsets, token counters, billing and source revisions.
    if source.is_antigravity() {
        return db
            .query_row(
                "SELECT position FROM ingest_cursors WHERE source='@sync-success-ms' AND stream=?1",
                [source.name()],
                |r| {
                    let value: u64 = super::decode(r, 0)?;
                    i64::try_from(value).map_err(|_| rusqlite::Error::InvalidQuery)
                },
            )
            .optional();
    }
    db.query_row(
        "SELECT last_success_ms FROM sync_source_success WHERE source=?1",
        [source.name()],
        |r| r.get(0),
    )
    .optional()
}

impl Ledger {
    /// Last completed explicit selection for this source; not an event time or a coverage guarantee.
    pub fn last_sync_success_ms(&self, source: Source) -> Result<Option<i64>> {
        Ok(last_success(&self.db, source)?)
    }

    pub(crate) fn read_sync_times(&self) -> Result<LastSuccessMs> {
        let tx = self.db.unchecked_transaction()?;
        let millis = |source| last_success(&tx, source).map(|time| time.map(|ms| ms.to_string()));
        let times = LastSuccessMs {
            kimi: millis(Source::Kimi)?,
            codex: millis(Source::Codex)?,
            claude: millis(Source::Claude)?,
            antigravity_app: millis(Source::AntigravityApp)?,
            antigravity_ide: millis(Source::AntigravityIde)?,
        };
        tx.commit()?;
        Ok(times)
    }

    pub(crate) fn record_sync_success(
        &self,
        source: Source,
        ms: i64,
        permit: Option<Permit<'_>>,
    ) -> Result<i64> {
        let mode = if permit.is_some() {
            TransactionBehavior::Exclusive
        } else {
            TransactionBehavior::Immediate
        };
        let tx = Transaction::new_unchecked(&self.db, mode)?;
        Permit::check(permit)?;
        if source.is_antigravity() {
            let saved = last_success(&tx, source)?;
            if saved.is_none_or(|prior| ms > prior) {
                tx.execute(
                    "INSERT INTO ingest_cursors(source,stream,position) VALUES('@sync-success-ms',?1,?2)
                     ON CONFLICT(source,stream) DO UPDATE SET position=excluded.position",
                    params![source.name(), ms.to_string()],
                )?;
            }
            Permit::check(permit)?;
            tx.commit()?;
            return Ok(saved.map_or(ms, |prior| prior.max(ms)));
        }
        tx.execute(
            "INSERT INTO sync_source_success (source,last_success_ms) VALUES (?1,?2) \
            ON CONFLICT(source) DO UPDATE SET last_success_ms=excluded.last_success_ms \
            WHERE sync_source_success.last_success_ms < excluded.last_success_ms",
            params![source.name(), ms],
        )?;
        let saved = tx.query_row(
            "SELECT last_success_ms FROM sync_source_success WHERE source=?1",
            [source.name()],
            |row| row.get(0),
        )?;
        Permit::check(permit)?;
        tx.commit()?;
        Ok(saved)
    }
}
