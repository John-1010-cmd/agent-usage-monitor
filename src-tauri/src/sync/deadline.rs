//! Native grants must survive neither sleep past expiry nor a backward
//! clock adjustment. Checks in a writer transaction call only clocks and an
//! atomic flag, never a caller-provided closure.
use super::Failure;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const TTL: Duration = Duration::from_secs(300);

#[derive(Clone, Copy)]
pub(crate) struct Deadline {
    started: Instant,
    wall: SystemTime,
    pub(crate) expires_at: u64,
}

impl Deadline {
    pub(crate) fn new() -> Result<Self, Failure> {
        let started = Instant::now();
        let wall = SystemTime::now();
        let ms = wall
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Failure::InvalidClock)?
            .as_millis()
            + TTL.as_millis();
        let expires_at = u64::try_from(ms).map_err(|_| Failure::InvalidClock)?;
        Ok(Self {
            started,
            wall,
            expires_at,
        })
    }
    pub(crate) fn valid(&self) -> bool {
        let now = SystemTime::now();
        self.started.elapsed() < TTL
            && now >= self.wall
            && now
                .duration_since(UNIX_EPOCH)
                .is_ok_and(|d| d.as_millis() < u128::from(self.expires_at))
    }
}

#[cfg(test)]
#[test]
fn grants_require_both_clocks_and_reject_wall_time_rollback() {
    let mut reversed = Deadline::new().unwrap();
    reversed.wall = SystemTime::now() + TTL;
    assert!(!reversed.valid());
    let mut expired = Deadline::new().unwrap();
    expired.expires_at = 0;
    assert!(!expired.valid());
    let mut elapsed = Deadline::new().unwrap();
    elapsed.started = Instant::now() - TTL;
    assert!(!elapsed.valid());
}

#[derive(Clone, Copy)]
pub(crate) struct Permit<'a> {
    pub(crate) deadline: Deadline,
    pub(crate) cancel: &'a AtomicBool,
}

impl Permit<'_> {
    pub(crate) fn valid(self) -> bool {
        !self.cancel.load(Ordering::Acquire) && self.deadline.valid()
    }
    pub(crate) fn check(permit: Option<Self>) -> Result<(), crate::ledger::Error> {
        if permit.is_none_or(Self::valid) {
            Ok(())
        } else {
            Err(crate::ledger::Error::GrantExpired)
        }
    }
}

#[cfg(test)]
#[test]
fn expired_or_cancelled_grants_cannot_advance_either_freshness_storage() {
    use crate::{
        ledger::{Error, Ledger},
        sync::Source,
    };
    let db = Ledger::open(":memory:").unwrap();
    let cancel = AtomicBool::new(false);
    let valid = Permit {
        deadline: Deadline::new().unwrap(),
        cancel: &cancel,
    };
    let mut expired = valid;
    expired.deadline.expires_at = 0;
    for source in [Source::Codex, Source::AntigravityIde] {
        assert_eq!(db.record_sync_success(source, 42, Some(valid)).unwrap(), 42);
        assert!(matches!(
            db.record_sync_success(source, 43, Some(expired)),
            Err(Error::GrantExpired)
        ));
        cancel.store(true, Ordering::Release);
        assert!(matches!(
            db.record_sync_success(source, 44, Some(valid)),
            Err(Error::GrantExpired)
        ));
        cancel.store(false, Ordering::Release);
        assert_eq!(db.last_sync_success_ms(source).unwrap(), Some(42));
    }
}

#[cfg(test)]
#[test]
fn expired_grant_rejects_batch_before_any_cursor_or_fact() {
    use crate::{
        kimi::{Checkpoint, wire_file::Window},
        ledger::{Error, Ledger, PreparedBatch},
    };
    let db = Ledger::open(":memory:").unwrap();
    let cancel = AtomicBool::new(false);
    let mut expired = Deadline::new().unwrap();
    expired.expires_at = 0;
    let batch = PreparedBatch::Kimi {
        revision: 0,
        previous: None,
        next: Checkpoint {
            offset: 1,
            stamp: "untrusted".into(),
        },
        facts: vec![],
    };
    let window = Window {
        permit: Some(Permit {
            deadline: expired,
            cancel: &cancel,
        }),
        ..Window::default()
    };
    assert!(matches!(
        db.commit_file_batch("fixture", batch, window),
        Err(Error::GrantExpired)
    ));
    assert_eq!(db.cursor("kimi", "fixture").unwrap(), 0);
}
