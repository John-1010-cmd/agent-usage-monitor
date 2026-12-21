//! Trusted, source-scoped backfill of events that have never had an estimate.
//! A pass owns no transaction between calls. Dropping a page discards its preview.
//! On conflict, start a fresh pass. Previously committed estimates remain frozen.

use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::{
    CatalogSnapshots, Ledger, PreviewEpoch, PricingInput, get_event, record_revision,
    select_pricing, write_pricing,
};
use crate::{
    kimi::SyncError,
    pricing::Decimal,
    sync::{Failure, Source, reason},
};

pub const MAX_PAGE_SIZE: usize = 256;

type Result<T> = std::result::Result<T, Failure>;

fn failed(error: super::Error) -> Failure {
    reason(SyncError::Ledger(error))
}

fn sql(error: rusqlite::Error) -> Failure {
    failed(error.into())
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(Failure::Cancelled)
    } else {
        Ok(())
    }
}

/// Positions are global first-ingest sequence numbers, not per-source counts.
/// Each reviewed event is either frozen, unresolved, or fillable.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Summary {
    pub source: Source,
    pub after: u64,
    pub through: u64,
    pub horizon: u64,
    pub reviewed: usize,
    pub frozen: usize,
    pub unresolved: usize,
    pub fillable: usize,
    /// Subset of fillable whose exact charge is zero.
    pub zero_cost: usize,
    /// Sum of new estimates only. None means there were no new estimates.
    pub amount_usd: Option<String>,
}

pub struct Pass<'db> {
    ledger: &'db Ledger,
    source: Source,
    page_size: usize,
    through: u64,
    horizon: u64,
    version: Option<String>,
    epoch: PreviewEpoch,
    scope: Option<Box<dyn Fn() -> Result<()> + 'db>>,
}

#[must_use = "confirm the page to advance the pass, or discard it to leave history unchanged"]
pub struct Page<'pass, 'db> {
    pass: &'pass mut Pass<'db>,
    summary: Summary,
}

/// Bind a pass to this open ledger, its current catalog and a fixed upper bound.
/// An empty catalog is allowed and yields unresolved events, never default rates.
pub fn start(ledger: &Ledger, source: Source, page_size: usize) -> Result<Pass<'_>> {
    if !(1..=MAX_PAGE_SIZE).contains(&page_size) {
        return Err(Failure::PreviewLimit);
    }
    let tx = ledger.db.unchecked_transaction().map_err(sql)?;
    let version = tx
        .query_row(
            "SELECT version FROM price_catalog_active WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)?;
    let epoch = PreviewEpoch::read(&tx).map_err(failed)?;
    let horizon = tx
        .query_row(
            "SELECT COALESCE(MAX(first_ingest_seq), 0) FROM usage_events WHERE source = ?1",
            [source.name()],
            |row| row.get(0),
        )
        .map_err(sql)?;
    tx.commit().map_err(sql)?;
    Ok(Pass {
        ledger,
        source,
        page_size,
        through: 0,
        horizon,
        version,
        epoch,
        scope: None,
    })
}

impl<'db> Pass<'db> {
    /// Resume a native owner's already confirmed boundary. The owner keeps
    /// the ledger epoch and price-file seal. No WebView value sets the cursor.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn resume(&mut self, through: u64, horizon: u64) -> Result<()> {
        if self.through != 0 || self.horizon != horizon || through > horizon {
            return Err(Failure::Conflict);
        }
        self.through = through;
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn bind(mut self, scope: impl Fn() -> Result<()> + 'db) -> Self {
        self.scope = Some(Box::new(scope));
        self
    }

    fn check_scope(&self) -> Result<()> {
        if let Some(validate) = &self.scope {
            validate()?;
        }
        Ok(())
    }

    pub fn catalog_version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    pub fn through(&self) -> u64 {
        self.through
    }

    pub fn horizon(&self) -> u64 {
        self.horizon
    }

    /// Includes untouched events in the page limit so a run with no matches
    /// can still report progress and check cancellation between pages.
    pub fn preview(&mut self, cancel: &AtomicBool) -> Result<Option<Page<'_, 'db>>> {
        check(cancel)?;
        self.check_scope()?;
        let tx = self.ledger.db.unchecked_transaction().map_err(sql)?;
        self.ledger
            .check_preview_epoch(&self.epoch)
            .map_err(failed)?;
        if self.through == self.horizon {
            tx.commit().map_err(sql)?;
            return Ok(None);
        }
        let summary = self.evaluate(&tx, cancel, false)?;
        check(cancel)?;
        tx.commit().map_err(sql)?;
        Ok(Some(Page {
            pass: self,
            summary,
        }))
    }

    fn evaluate(&self, tx: &Transaction<'_>, cancel: &AtomicBool, apply: bool) -> Result<Summary> {
        let source = self.source.name();
        // Seek on the integer primary key. Avoid a repeated sort of every
        // remaining event via the (source, event_key) index on each page.
        let keys = {
            let mut stmt = tx
                .prepare(
                    "SELECT first_ingest_seq, event_key FROM usage_events NOT INDEXED
                     WHERE source = ?1 AND first_ingest_seq > ?2 AND first_ingest_seq <= ?3
                     ORDER BY first_ingest_seq LIMIT ?4",
                )
                .map_err(sql)?;
            let rows = stmt
                .query_map(
                    params![source, self.through, self.horizon, self.page_size],
                    |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
                )
                .map_err(sql)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)?
        };
        let mut summary = Summary {
            source: self.source,
            after: self.through,
            through: keys.last().ok_or(Failure::Conflict)?.0,
            horizon: self.horizon,
            reviewed: keys.len(),
            frozen: 0,
            unresolved: 0,
            fillable: 0,
            zero_cost: 0,
            amount_usd: None,
        };
        let mut catalogs = CatalogSnapshots::default();
        let mut total = Decimal::ZERO;
        for (_, key) in keys {
            check(cancel)?;
            let stored = get_event(tx, source, &key)
                .map_err(sql)?
                .ok_or(Failure::Conflict)?;
            // A model correction can displace a successful quote and leave
            // the current charge empty. Its original version is still binding.
            let row = &stored.row;
            if row.charge.is_some()
                || row.price.is_some()
                || row.pricing_audit.as_ref().is_some_and(|audit| audit.frozen)
                || stored.direct_quote().is_some()
            {
                summary.frozen += 1;
                continue;
            }
            let pricing = select_pricing(
                tx,
                &mut catalogs,
                PricingInput {
                    source,
                    key: &key,
                    raw_model: row.raw_model.as_deref(),
                    tokens: &row.tokens,
                    previous: Some(&stored),
                    direct_offer: None,
                },
            )
            .map_err(failed)?;
            let Some(charge) = &pricing.charge else {
                summary.unresolved += 1;
                continue;
            };
            if pricing.audit.as_ref().map(|audit| &audit.catalog_version) != self.version.as_ref() {
                return Err(Failure::Conflict);
            }
            let amount = Decimal::parse(&charge.total).map_err(|_| Failure::InvalidData)?;
            total = total.add(amount).map_err(|_| Failure::InvalidData)?;
            summary.fillable += 1;
            summary.zero_cost += usize::from(amount == Decimal::ZERO);
            if apply {
                check(cancel)?;
                write_pricing(
                    tx,
                    source,
                    &key,
                    pricing.price.as_ref(),
                    charge,
                    pricing.audit.as_ref(),
                )
                .map_err(sql)?;
            }
        }
        summary.amount_usd = (summary.fillable > 0).then(|| total.render());
        Ok(summary)
    }
}

impl Page<'_, '_> {
    pub fn summary(&self) -> &Summary {
        &self.summary
    }

    /// Recheck and recompute under the writer lock. Cancellation rolls back
    /// this page only. Preview it again after clearing the cancellation flag.
    pub fn confirm(self, cancel: &AtomicBool) -> Result<Summary> {
        check(cancel)?;
        let pass = self.pass;
        pass.check_scope()?;
        let tx = Transaction::new_unchecked(&pass.ledger.db, TransactionBehavior::Immediate)
            .map_err(sql)?;
        check(cancel)?;
        // The write lock may have taken time to acquire. No journal exists
        // yet, so the standalone store check is still meaningful here.
        pass.check_scope()?;
        pass.ledger
            .check_preview_epoch(&pass.epoch)
            .map_err(failed)?;
        let result = (|| {
            let summary = pass.evaluate(&tx, cancel, true)?;
            if summary != self.summary {
                return Err(Failure::Conflict);
            }
            check(cancel)?;
            if summary.fillable > 0 {
                record_revision(&tx, pass.source.name(), true).map_err(failed)?;
            }
            check(cancel)?;
            Ok(summary)
        })();
        // SQLite counts rolled-back writes in total_changes. Capture under
        // the writer lock so a retry cannot bless another connection's commit.
        let epoch = PreviewEpoch::read(&tx).map_err(failed)?;
        match result {
            Ok(summary) if !cancel.load(Ordering::Acquire) => {
                tx.commit().map_err(sql)?;
                pass.epoch = epoch;
                pass.through = summary.through;
                Ok(summary)
            }
            other => {
                tx.rollback().map_err(sql)?;
                pass.epoch = epoch;
                Err(other.err().unwrap_or(Failure::Cancelled))
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{
        catalog::{Catalog, CatalogEntry, Layer, Rule},
        ledger::{Batch, Candidate},
        pricing::Tokens,
    };

    #[test]
    fn cancellation_after_first_update_rolls_back_the_whole_page_and_allows_retry() {
        let db = Ledger::open(":memory:").unwrap();
        let events = ["a", "b"].map(|key| Candidate {
            key: key.into(),
            raw_model: Some("example".into()),
            revision: 1,
            tokens: Tokens {
                new_input: Some(0),
                cache_read: Some(0),
                cache_write: Some(0),
                output: Some(1),
                total_input: None,
            },
            ..Candidate::default()
        });
        db.commit(Batch {
            source: "codex",
            stream: "mock",
            from: 0,
            through: 1,
            events: &events,
            states: &[],
        })
        .unwrap();
        db.activate_catalog(&Catalog {
            version: "v1".into(),
            entries: vec![CatalogEntry {
                source: "codex".into(),
                model: "example".into(),
                layer: Layer::Manual,
                rule: Rule::Rates(["0", "0", "0", "2"].map(String::from)),
            }],
            ..Catalog::default()
        })
        .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&cancel);
        let mut armed = true;
        db.db.update_hook(Some(move |_, db: &str, table: &str, _| {
            if armed && db == "main" && table == "usage_events" {
                armed = false;
                signal.store(true, Ordering::Release);
            }
        }));
        let mut pass = start(&db, Source::Codex, 2).unwrap();
        let page = pass.preview(&cancel).unwrap().unwrap();
        assert_eq!(page.confirm(&cancel), Err(Failure::Cancelled));
        assert_eq!(pass.through(), 0);
        assert_eq!(db.historical_revision().unwrap(), 0);
        assert_eq!(db.source_revision("codex").unwrap(), 1);
        for key in ["a", "b"] {
            assert!(db.get("codex", key).unwrap().unwrap().charge.is_none());
        }
        cancel.store(false, Ordering::Release);
        let page = pass.preview(&cancel).unwrap().unwrap();
        assert_eq!(
            page.confirm(&cancel).unwrap().amount_usd.as_deref(),
            Some("0.000004")
        );
        assert_eq!(db.historical_revision().unwrap(), 1);
        assert_eq!(pass.through(), pass.horizon());
    }
}
