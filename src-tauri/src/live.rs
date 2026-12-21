//! In-memory observations from continuous following only.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[cfg(unix)]
mod replay;

use crate::{
    monitor::{
        Active, LiveView, NoRate, ResponseKey, Scope, Signal, SignalKind, Tool, displayable_model,
        identity_digest, mark,
    },
    recent::RecentSamples,
};

#[derive(Default)]
pub struct Live {
    responses: BTreeMap<ResponseKey, Response>,
    observed_through_ms: i64,
    // A cancellation or unconfirmed terminal needs exact replay protection until
    // the writer confirms a durable replacement, or the entire generation resets.
    closed: BTreeSet<[u8; 32]>,
    #[cfg(unix)]
    replay: Option<replay::Replay>,
}

fn fingerprint(key: &ResponseKey) -> [u8; 32] {
    identity_digest(key.source, &[&key.session, &key.agent, &key.response])
}

#[derive(Default)]
struct Response {
    model: Option<String>,
    source_ms: i64,
    observed_ms: i64,
    unsupported: bool,
    counts: VecDeque<(i64, u64)>,
}

const WINDOW_MS: i64 = 5_000;
const ACTIVITY_MS: i64 = 10_000;

impl Response {
    fn rate(&self, start_ms: i64, now_ms: i64) -> Result<f64, NoRate> {
        if self.unsupported {
            return Err(NoRate::Unsupported);
        }
        let cutoff = now_ms.saturating_sub(WINDOW_MS);
        let &(last, end) = self.counts.back().ok_or(NoRate::Waiting)?;
        let skip = self
            .counts
            .partition_point(|&(ms, _)| ms <= cutoff || ms < start_ms);
        let &(first, base) = self.counts.get(skip).ok_or(NoRate::Stale)?;
        if first >= last || end < base {
            return Err(if skip > 0 {
                NoRate::Stale
            } else {
                NoRate::Waiting
            });
        }
        Ok((end - base) as f64 * 1000.0 / last.abs_diff(first) as f64)
    }

    fn row(&self, key: &ResponseKey, start_ms: i64, now_ms: i64) -> Active {
        let rate = self.rate(start_ms, now_ms);
        Active {
            source: key.source,
            session_mark: mark(key.source, &[&key.session]),
            agent_mark: mark(key.source, &[&key.session, &key.agent]),
            response_mark: mark(key.source, &[&key.session, &key.agent, &key.response]),
            raw_model: self.model.clone(),
            source_ms: self.source_ms,
            observed_ms: self.observed_ms,
            tok_s: rate.ok(),
            reason: rate.err(),
        }
    }
}

impl Live {
    /// Supply a private, empty, already unlinked read/write file for large
    /// cancellation sets. The default constructor never accesses the filesystem.
    #[cfg(unix)]
    pub fn with_replay_file(file: std::fs::File) -> std::io::Result<Self> {
        Ok(Self {
            replay: Some(replay::Replay::new(file)?),
            ..Self::default()
        })
    }

    fn advance(&mut self, observed_ms: i64) {
        if observed_ms > self.observed_through_ms {
            self.observed_through_ms = observed_ms;
            let cutoff = observed_ms.saturating_sub(ACTIVITY_MS);
            self.responses.retain(|_, state| {
                if state.source_ms <= cutoff {
                    return false;
                }
                // Keep one expired point to distinguish Stale from Waiting on a heartbeat.
                let expired = observed_ms.saturating_sub(WINDOW_MS);
                while state.counts.get(1).is_some_and(|&(ms, _)| ms <= expired) {
                    state.counts.pop_front();
                }
                if state.counts.capacity() > 4 * state.counts.len().max(4) {
                    state.counts.shrink_to_fit();
                }
                true
            });
        }
    }

    /// Apply a complete writer round, including idle rounds. The writer must recheck
    /// every incoming key against the same durable ledger on every round, including
    /// replays. Use `reset` before changing ledger generations or delivery modes.
    pub fn observe_reconciled(
        &mut self,
        now_ms: i64,
        persisted: &[ResponseKey],
        signals: impl IntoIterator<Item = Signal>,
    ) {
        self.advance(now_ms);
        let booked: BTreeSet<_> = persisted.iter().collect();
        for key in persisted {
            self.responses.remove(key);
            if !self.closed.is_empty() {
                self.closed.remove(&fingerprint(key));
            }
        }
        for signal in signals {
            if !booked.contains(&signal.key) {
                self.observe(signal);
            }
        }
    }

    pub fn observe(&mut self, signal: Signal) {
        self.advance(signal.observed_ms);
        if matches!(signal.kind, SignalKind::End | SignalKind::Cancel) {
            self.retire(&signal.key);
            return;
        }
        let digest = fingerprint(&signal.key);
        if self.closed.contains(&digest) {
            return;
        }
        #[cfg(unix)]
        if let Some(replay) = &self.replay
            && replay.contains(&digest).unwrap_or(true)
        {
            // An unreadable bucket cannot prove this is a new response.
            self.responses.remove(&signal.key);
            return;
        }
        if signal.source_ms > signal.observed_ms || signal.source_ms < 0 {
            self.responses.remove(&signal.key);
            return;
        }
        if signal.source_ms <= self.observed_through_ms.saturating_sub(ACTIVITY_MS) {
            return;
        }
        let state = self.responses.entry(signal.key).or_default();
        if signal.source_ms < state.source_ms || signal.observed_ms < state.observed_ms {
            state.counts.clear();
            return;
        }
        state.model = signal.model.filter(|m| displayable_model(m));
        state.source_ms = signal.source_ms;
        state.observed_ms = signal.observed_ms;
        match signal.kind {
            SignalKind::NoCounter => {
                state.counts.clear();
                state.unsupported = true;
            }
            SignalKind::Count(count) => {
                state.unsupported = false;
                if state
                    .counts
                    .back()
                    .is_some_and(|&(ms, n)| ms >= signal.source_ms || n > count)
                {
                    state.counts.clear();
                }
                let cutoff = signal.source_ms.saturating_sub(WINDOW_MS);
                while state.counts.front().is_some_and(|&(ms, _)| ms <= cutoff) {
                    state.counts.pop_front();
                }
                state.counts.push_back((signal.source_ms, count));
            }
            _ => {}
        }
    }

    pub(crate) fn retire(&mut self, key: &ResponseKey) {
        self.responses.remove(key);
        let digest = fingerprint(key);
        #[cfg(unix)]
        if self.closed.len() >= 4096
            && !self.closed.contains(&digest)
            && let Some(replay) = &mut self.replay
            && replay.insert(&digest).is_ok()
        {
            return;
        }
        // Preserve exact replay protection in memory on scratch write failure.
        self.closed.insert(digest);
    }

    /// Old activity can still be fresh, but counts across a gap are incomparable.
    /// Retain cancellation fingerprints to prevent delayed evidence reviving a row.
    pub(crate) fn break_counts(&mut self, source: Tool) {
        for (key, state) in &mut self.responses {
            if key.source == source {
                state.counts.clear();
            }
        }
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    pub(crate) fn tracked(&self) -> impl Iterator<Item = &ResponseKey> {
        self.responses.keys()
    }

    /// A clock discontinuity or sleep invalidates observations, not the
    /// cancellation history of this ledger generation.
    pub(crate) fn interrupt(&mut self) {
        self.responses.clear();
        self.observed_through_ms = 0;
    }

    pub fn reset(&mut self) {
        self.interrupt();
        self.closed.clear();
        #[cfg(unix)]
        if let Some(replay) = &mut self.replay {
            replay.clear();
        }
    }

    pub fn read(
        &self,
        scope: &Scope,
        start_ms: i64,
        now_ms: i64,
        recent: &RecentSamples,
    ) -> LiveView {
        let mut view = LiveView {
            as_of_ms: now_ms,
            ..LiveView::default()
        };
        if !scope.ends_now() {
            return view;
        }
        view.recent = recent.completion(scope, start_ms, now_ms);
        view.active = self
            .responses
            .iter()
            .filter(|(key, state)| {
                state.source_ms >= start_ms
                    && state.source_ms > now_ms.saturating_sub(ACTIVITY_MS)
                    && state.observed_ms <= now_ms
                    && scope.matches(key.source, state.model.as_deref())
            })
            .map(|(key, state)| state.row(key, start_ms, now_ms))
            .collect();
        view
    }
}
