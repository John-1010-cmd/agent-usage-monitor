use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::{Ledger, Result};
use crate::{dashboard::LastSuccessMs, sync::Source};

fn last_success(db: &rusqlite::Connection, source: Source) -> rusqlite::Result<Option<i64>> {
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
        };
        tx.commit()?;
        Ok(times)
    }

    pub(crate) fn record_sync_success(&self, source: Source, ms: i64) -> Result<i64> {
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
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
        tx.commit()?;
        Ok(saved)
    }
}
