use std::fmt::Write;

use rusqlite::{Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::{
    dashboard::{Detail, Mode, PAGE_SIZE, Page, ReadError, Request, Snapshot, Source, Summary},
    monitor::displayable_model,
    pricing::{Charge, Decimal, Tokens},
};

use super::{Ledger, decode_text};

type ReadResult<T> = Result<T, ReadError>;

impl Ledger {
    pub fn read_dashboard(&self, req: &Request) -> Result<Page, ReadError> {
        if req.page == 0 || (req.page > 1 && req.snapshot.is_none()) {
            return Err(ReadError::InvalidRequest);
        }
        let bounds = req
            .snapshot
            .as_ref()
            .map(|snapshot| {
                if snapshot.mode != req.mode
                    || snapshot.source != req.source
                    || snapshot.digest.len() != 64
                    || !snapshot
                        .digest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    return Err(ReadError::InvalidRequest);
                }
                Ok((counter(&snapshot.watermark)?, counter(&snapshot.revision)?))
            })
            .transpose()?;

        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Deferred)
            .map_err(unavailable)?;
        let (current_watermark, current_revision): (i64, i64) = tx
            .query_row(
                "SELECT (SELECT COALESCE(MAX(first_ingest_seq), 0) FROM usage_events),
                        historical_revision FROM ledger_meta WHERE singleton = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(unavailable)?;
        if current_watermark < 0 || current_revision < 0 {
            return Err(ReadError::LedgerUnavailable);
        }
        let (watermark, revision) = bounds.unwrap_or((current_watermark, current_revision));
        if watermark > current_watermark || revision != current_revision {
            return Err(ReadError::SnapshotExpired);
        }
        let page = read_view(&tx, req, watermark, revision)?;
        tx.commit().map_err(unavailable)?;
        Ok(page)
    }
}

fn read_view(
    tx: &Transaction<'_>,
    req: &Request,
    watermark: i64,
    revision: i64,
) -> ReadResult<Page> {
    let filter = match req.source {
        Source::All => None,
        Source::Kimi => Some("kimi"),
        Source::Codex => Some("codex"),
        Source::AntigravityApp => Some("antigravity_app"),
        Source::AntigravityIde => Some("antigravity_ide"),
    };
    let mut query = tx
        .prepare(
            "SELECT first_ingest_seq, source, event_key, occurred_at_ms, session, raw_model,
                    tokens, charge
             FROM usage_events
             WHERE occurred_at_ms IS NOT NULL AND source IN ('kimi', 'codex', 'antigravity_app', 'antigravity_ide')
               AND (?1 IS NULL OR source = ?1) AND first_ingest_seq <= ?2
             ORDER BY occurred_at_ms DESC, source ASC, event_key ASC",
        )
        .map_err(unavailable)?;
    let mut entries = query
        .query(params![filter, watermark])
        .map_err(unavailable)?;
    let mut rows = Vec::new();
    let page_size = u64::from(PAGE_SIZE);
    let start = u64::from(req.page - 1) * page_size;
    let window = start..start + page_size;
    let mut totals = Totals::default();
    // A restored database can reuse both counters. Fingerprint the whole capped view.
    let mut digest = Sha256::new();
    digest.update(b"dashboard-view-v1\0");
    digest.update([match req.mode {
        Mode::Local => 0,
        Mode::Sample => 1,
    }]);
    hash_text(&mut digest, filter);
    digest.update(watermark.to_be_bytes());
    digest.update(revision.to_be_bytes());

    while let Some(row) = entries.next().map_err(unavailable)? {
        let seq: i64 = row.get(0).map_err(unavailable)?;
        let name: String = row.get(1).map_err(unavailable)?;
        let key: String = row.get(2).map_err(unavailable)?;
        let time: i64 = row.get(3).map_err(unavailable)?;
        let session: Option<String> = row.get(4).map_err(unavailable)?;
        let raw_model: Option<String> = row.get(5).map_err(unavailable)?;
        let token_json: String = row.get(6).map_err(unavailable)?;
        let charge_json: Option<String> = row.get(7).map_err(unavailable)?;
        let source = match name.as_str() {
            "kimi" => Source::Kimi,
            "codex" => Source::Codex,
            "antigravity_app" => Source::AntigravityApp,
            "antigravity_ide" => Source::AntigravityIde,
            _ => return Err(ReadError::LedgerUnavailable),
        };
        if seq <= 0 {
            return Err(ReadError::LedgerUnavailable);
        }
        digest.update(seq.to_be_bytes());
        digest.update(time.to_be_bytes());
        for field in [
            Some(name.as_str()),
            Some(key.as_str()),
            session.as_deref(),
            raw_model.as_deref(),
            Some(token_json.as_str()),
            charge_json.as_deref(),
        ] {
            hash_text(&mut digest, field);
        }

        let tokens: Tokens = decode_text(6, &token_json).map_err(unavailable)?;
        let (known_tokens, tokens_complete) = tokens.known_total().map_err(unavailable)?;
        let cost = charge_json.as_deref().map(read_cost).transpose()?;
        if window.contains(&u64::from(totals.records)) {
            let tokens = tokens.normalized().map_err(unavailable)?;
            rows.push(Detail {
                id: seq.to_string(),
                source,
                occurred_at_ms: time.to_string(),
                session_mark: session
                    .as_deref()
                    .map(|session| session_mark(&name, session)),
                raw_model: raw_model.filter(|label| displayable_model(label)),
                known_tokens: known_tokens.to_string(),
                tokens_complete,
                new_input: tokens.new_input.map(|count| count.to_string()),
                cache_read: tokens.cache_read.map(|count| count.to_string()),
                cache_write: tokens.cache_write.map(|count| count.to_string()),
                output: tokens.output.map(|count| count.to_string()),
                cost_usd: cost.map(Decimal::render),
            });
        }
        totals.add(known_tokens, tokens_complete, cost)?;
    }

    let digest = hex(&digest.finalize());
    if req
        .snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.digest != digest)
    {
        return Err(ReadError::SnapshotExpired);
    }
    let page_count = totals.records.div_ceil(PAGE_SIZE).max(1);
    if req.page > page_count {
        return Err(ReadError::InvalidRequest);
    }
    Ok(Page {
        snapshot: Snapshot {
            mode: req.mode,
            source: req.source,
            watermark: watermark.to_string(),
            revision: revision.to_string(),
            digest,
        },
        page: req.page,
        page_count,
        summary: totals.summary(),
        rows,
    })
}

pub(super) fn read_cost(text: &str) -> ReadResult<Decimal> {
    let charge: Charge = decode_text(7, text).map_err(unavailable)?;
    let total = Decimal::parse(&charge.total).map_err(unavailable)?;
    let components = charge
        .components
        .iter()
        .try_fold(Decimal::ZERO, |sum, part| sum.add(Decimal::parse(part)?))
        .map_err(unavailable)?;
    if total != components {
        return Err(ReadError::LedgerUnavailable);
    }
    Ok(total)
}

#[derive(Default)]
struct Totals {
    records: u32,
    known_tokens: u128,
    incomplete_token_records: u32,
    cost: Option<Decimal>,
    priced_records: u32,
}

impl Totals {
    fn add(&mut self, tokens: u64, complete: bool, cost: Option<Decimal>) -> ReadResult<()> {
        self.records = self
            .records
            .checked_add(1)
            .ok_or(ReadError::LedgerUnavailable)?;
        self.known_tokens = self
            .known_tokens
            .checked_add(u128::from(tokens))
            .ok_or(ReadError::LedgerUnavailable)?;
        self.incomplete_token_records += u32::from(!complete);
        if let Some(cost) = cost {
            self.priced_records += 1;
            self.cost = Some(match self.cost {
                Some(total) => total.add(cost).map_err(unavailable)?,
                None => cost,
            });
        }
        Ok(())
    }

    fn summary(self) -> Summary {
        Summary {
            records: self.records,
            known_tokens: self.known_tokens.to_string(),
            incomplete_token_records: self.incomplete_token_records,
            known_cost_usd: self.cost.map(Decimal::render),
            priced_records: self.priced_records,
        }
    }
}

fn hash_text(digest: &mut Sha256, text: Option<&str>) {
    if let Some(text) = text {
        digest.update([1]);
        digest.update((text.len() as u64).to_be_bytes());
        digest.update(text.as_bytes());
    } else {
        digest.update([0]);
    }
}

fn session_mark(source: &str, session: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"dashboard-session-v1\0");
    hash_text(&mut digest, Some(source));
    hash_text(&mut digest, Some(session));
    hex(&digest.finalize()[..6])
}

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut encoded, "{byte:02x}").expect("writing to a String cannot fail");
    }
    encoded
}

pub(super) fn counter(text: &str) -> ReadResult<i64> {
    if text.len() > 19 {
        return Err(ReadError::InvalidRequest);
    }
    let value: i64 = text.parse().map_err(|_| ReadError::InvalidRequest)?;
    if value < 0 || value.to_string() != text {
        return Err(ReadError::InvalidRequest);
    }
    Ok(value)
}

fn unavailable<T>(_: T) -> ReadError {
    ReadError::LedgerUnavailable
}
