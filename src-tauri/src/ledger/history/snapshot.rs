use super::{bounds, unavailable};
use crate::{
    dashboard::ReadError::{self, InvalidRequest, LedgerUnavailable, SnapshotExpired},
    ledger::dashboard_read::counter,
    monitor::{HistoryRequest, Snapshot, displayable_model},
};
use rusqlite::Transaction;

pub(super) fn open(
    tx: &Transaction<'_>,
    request: &HistoryRequest,
    now_ms: i64,
    generation: &str,
) -> Result<(Snapshot, i64), ReadError> {
    let scope = &request.scope;
    if request.page == 0
        || scope.model.as_ref().is_some_and(|m| {
            scope.source.is_some_and(|s| s != m.source)
                || m.name.as_deref().is_some_and(|s| !displayable_model(s))
        })
    {
        return Err(InvalidRequest);
    }
    let (current, revision): (i64, i64) = tx
        .query_row(
            "SELECT (SELECT COALESCE(MAX(first_ingest_seq), 0) FROM usage_events),
                    historical_revision FROM ledger_meta WHERE singleton = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(unavailable)?;
    if current < 0 || revision < 0 {
        return Err(LedgerUnavailable);
    }
    if let Some(previous) = &request.snapshot {
        if previous.scope != *scope {
            return Err(InvalidRequest);
        }
        let watermark = counter(&previous.watermark)?;
        if previous.generation != generation
            || counter(&previous.revision)? != revision
            || watermark > current
        {
            return Err(SnapshotExpired);
        }
        if bounds(scope, previous.as_of_ms)? != (previous.start_ms, previous.end_ms) {
            return Err(SnapshotExpired);
        }
        return Ok((previous.clone(), watermark));
    }
    let (start_ms, end_ms) = bounds(scope, now_ms)?;
    let snapshot = Snapshot {
        scope: scope.clone(),
        as_of_ms: now_ms,
        start_ms,
        end_ms,
        generation: generation.into(),
        revision: revision.to_string(),
        watermark: current.to_string(),
        digest: String::new(),
    };
    Ok((snapshot, current))
}

use sha2::{Digest, Sha256};

pub(super) struct Fingerprint {
    digest: Sha256,
    buffer: Vec<u8>,
}

pub(super) fn fingerprint(snapshot: &Snapshot) -> Result<Fingerprint, ReadError> {
    let mut digest = Sha256::new();
    digest.update(b"history-v1\0");
    let header = serde_json::to_vec(&(
        &snapshot.scope,
        snapshot.as_of_ms,
        snapshot.start_ms,
        snapshot.end_ms,
        &snapshot.generation,
        &snapshot.watermark,
        &snapshot.revision,
    ))
    .map_err(unavailable)?;
    digest.update((header.len() as u64).to_be_bytes());
    digest.update(header);
    Ok(Fingerprint {
        digest,
        buffer: Vec::with_capacity(8192),
    })
}

impl Fingerprint {
    // Preserve the v1 framing and order across all rows, including unselected candidates.
    pub(super) fn include(&mut self, row: &rusqlite::Row<'_>) -> Result<(), ReadError> {
        use rusqlite::types::ValueRef;
        for index in 0..row.as_ref().column_count() {
            match row.get_ref(index).map_err(unavailable)? {
                ValueRef::Null => self.buffer.push(0),
                ValueRef::Integer(value) => {
                    self.buffer.push(1);
                    self.buffer.extend_from_slice(&value.to_be_bytes());
                }
                ValueRef::Text(text) => {
                    self.buffer.push(2);
                    self.buffer
                        .extend_from_slice(&(text.len() as u64).to_be_bytes());
                    if text.len() > 4096 {
                        self.flush();
                        self.digest.update(text);
                    } else {
                        self.buffer.extend_from_slice(text);
                    }
                }
                _ => return Err(LedgerUnavailable),
            }
        }
        if self.buffer.len() >= 4096 {
            self.flush();
        }
        Ok(())
    }
    fn flush(&mut self) {
        self.digest.update(&self.buffer);
        self.buffer.clear();
    }
}

pub(super) fn finish(
    snapshot: &mut Snapshot,
    mut fingerprint: Fingerprint,
    replaying: bool,
) -> Result<(), ReadError> {
    fingerprint.flush();
    let actual = crate::ledger::dashboard_read::hex(&fingerprint.digest.finalize());
    if replaying && actual != snapshot.digest {
        return Err(SnapshotExpired);
    }
    snapshot.digest = actual;
    Ok(())
}
