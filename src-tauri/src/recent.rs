//! Ephemeral completion statistics for explicit, trusted passes. No replay from history.
use std::{collections::BTreeMap, time::SystemTime};

use crate::{
    ledger::{Candidate, Ledger},
    monitor::{Completion, Scope, Tool},
    sync::{self, Outcome, Report, SelectedFile, Source},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pass {
    CatchUp,
    /// The caller attests continuous online following, never a rescan or a rebuild.
    Follow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Timing {
    KimiStream,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    pub samples: usize,
    pub median_tok_s: f64,
    pub last_completed_ms: i64,
    /// End of the read pass that saw the newest completion, not its source timestamp.
    pub last_observed_ms: i64,
    pub timing: Timing,
}

const WINDOW_MS: i64 = 300_000;
const MAX_SAMPLES: usize = 5;

#[derive(Clone)]
struct Sample {
    key: String,
    completed_ms: i64,
    observed_ms: i64,
    rate: f64,
}

impl Sample {
    fn newest_first(&self, other: &Self) -> std::cmp::Ordering {
        other
            .completed_ms
            .cmp(&self.completed_ms)
            .then_with(|| self.key.cmp(&other.key))
    }
}

// Kimi is the only timed source. Keep the top five per original model, including unknown,
// both while staging a file and after merging it with previously published samples.
#[derive(Clone, Default)]
struct Newest(BTreeMap<Option<String>, Vec<Sample>>);

impl Newest {
    fn push(&mut self, model: Option<String>, sample: Sample) {
        let bucket = self.0.entry(model).or_default();
        bucket.push(sample);
        bucket.sort_unstable_by(Sample::newest_first);
        bucket.truncate(MAX_SAMPLES);
    }
}

struct Anchor {
    generation: String,
    through: u64,
    since_ms: i64,
}

/// Provisional, including during a write transaction. Only a verified file report may publish it.
pub(crate) struct Observation {
    pub generation: Option<String>,
    interval: Option<(i64, i64)>,
    terminals: Newest,
}

/// Callers supply only attested per-response generation time, excluding task duration and TTFT.
pub(crate) fn generation_sample(
    output: Option<u64>,
    generation_ms: Option<u64>,
) -> Option<(u64, u64)> {
    output
        .zip(generation_ms)
        .filter(|&(tokens, ms)| tokens > 0 && ms >= 100)
}

impl Observation {
    pub(crate) fn inserted(&mut self, event: &Candidate, generation_ms: Option<u64>) {
        let (Some((since, start)), Some(at), Some((output, duration))) = (
            self.interval,
            event.occurred_at_ms,
            generation_sample(event.tokens.output, generation_ms),
        ) else {
            return;
        };
        if at <= since || at > start || at <= start - WINDOW_MS {
            return;
        }
        self.terminals.push(
            event
                .raw_model
                .clone()
                .filter(|m| crate::monitor::displayable_model(m)),
            Sample {
                key: event.key.clone(),
                completed_ms: at,
                observed_ms: start,
                rate: output as f64 * 1000.0 / duration as f64,
            },
        );
    }
}

#[derive(Clone, Default)]
pub struct RecentSamples(Newest);

impl RecentSamples {
    pub(crate) fn completion(
        &self,
        scope: &Scope,
        start_ms: i64,
        now_ms: i64,
    ) -> Option<Completion> {
        let summary = self.0.summary(start_ms, now_ms, Some(scope))?;
        Some(Completion {
            samples: summary.samples as u32,
            median_tok_s: summary.median_tok_s,
            completed_ms: summary.last_completed_ms,
            observed_ms: summary.last_observed_ms,
            estimated: false,
        })
    }
}

pub struct Recent<'db> {
    ledger: &'db Ledger,
    followed: BTreeMap<String, Anchor>,
    samples: Newest,
    last_ms: Option<i64>,
}

impl<'db> Recent<'db> {
    pub fn new(ledger: &'db Ledger) -> Self {
        Self {
            ledger,
            followed: BTreeMap::new(),
            samples: Newest::default(),
            last_ms: None,
        }
    }

    pub fn snapshot(&self) -> RecentSamples {
        RecentSamples(self.samples.clone())
    }

    fn tick(&mut self, time: SystemTime) -> Option<i64> {
        let Ok(now) = sync::milliseconds(time) else {
            self.reset();
            return None;
        };
        if self.last_ms.is_some_and(|last| now < last) {
            self.reset();
            return None;
        }
        self.last_ms = Some(now);
        self.samples.0.retain(|_, bucket| {
            bucket.retain(|s| s.completed_ms > now - WINDOW_MS);
            !bucket.is_empty()
        });
        Some(now)
    }

    /// Call on wake or rebuild. The first subsequent observation of each stream is history.
    pub fn reset(&mut self) {
        *self = Self::new(self.ledger);
    }

    /// A normal write sync of an explicit selection. Pass the full tracked set each time;
    /// omitting a stream breaks continuity. The clock bounds reading, not generation time.
    #[must_use]
    pub fn sync_once(
        &mut self,
        files: &mut [SelectedFile<'_>],
        pass: Pass,
        mut clock: impl FnMut() -> SystemTime,
    ) -> Report {
        let start = self.tick(clock());
        let prior = std::mem::take(&mut self.followed);
        let mut observed: Vec<_> = files
            .iter()
            .map(|file| Observation {
                generation: None,
                interval: prior
                    .get(file.stream)
                    .filter(|_| pass == Pass::Follow)
                    .map(|anchor| anchor.since_ms)
                    .zip(start),
                terminals: Newest::default(),
            })
            .collect();
        let mut end = None;
        let report = sync::run_once(
            self.ledger,
            files,
            || {
                let now = clock();
                end = Some(now);
                now
            },
            &mut observed,
        );
        let Some(now) = end.and_then(|t| self.tick(t)) else {
            return report;
        };
        for file in &report.kimi.files {
            if !matches!(file.outcome, Outcome::ReadThrough | Outcome::AwaitingLine)
                || file.flagged_lines > 0
            {
                continue;
            }
            let stream = files[file.index].stream;
            let observation = &mut observed[file.index];
            let (Some(generation), Some(through)) = (observation.generation.take(), file.through)
            else {
                continue;
            };
            let continuous = prior.get(stream).filter(|a| {
                pass == Pass::Follow
                    && a.generation == generation
                    && a.through == through - file.confirmed_bytes
            });
            if continuous.is_some() {
                for (model, bucket) in std::mem::take(&mut observation.terminals.0) {
                    for mut sample in bucket {
                        if sample.completed_ms > now - WINDOW_MS {
                            sample.observed_ms = now;
                            self.samples.push(model.clone(), sample);
                        }
                    }
                }
            }
            // The complete lines before a fragment stand, but its eventual completion is catch-up.
            if file.outcome == Outcome::ReadThrough {
                self.followed.insert(
                    stream.into(),
                    Anchor {
                        generation,
                        through,
                        since_ms: continuous.map_or(now, |a| a.since_ms),
                    },
                );
            }
        }
        report
    }

    /// Current five-minute window only. No known timing means no rate, not a zero rate.
    pub fn summary(&mut self, now: SystemTime, source: Option<Source>) -> Option<Summary> {
        let now_ms = self.tick(now)?;
        if source.is_some_and(|s| s != Source::Kimi) {
            return None;
        }
        self.samples.summary(i64::MIN, now_ms, None)
    }
}

impl Newest {
    fn summary(&self, start_ms: i64, now_ms: i64, scope: Option<&Scope>) -> Option<Summary> {
        let mut samples: Vec<_> = self
            .0
            .iter()
            .filter(|(model, _)| {
                scope.is_none_or(|scope| scope.matches(Tool::Kimi, model.as_deref()))
            })
            .flat_map(|(_, bucket)| bucket)
            .filter(|s| {
                s.completed_ms >= start_ms
                    && s.completed_ms > now_ms.saturating_sub(WINDOW_MS)
                    && s.observed_ms <= now_ms
            })
            .collect();
        samples.sort_unstable_by(|a, b| a.newest_first(b));
        samples.truncate(MAX_SAMPLES);
        let newest = samples.first()?;
        let mut rates: Vec<_> = samples.iter().map(|s| s.rate).collect();
        rates.sort_by(f64::total_cmp);
        let n = rates.len();
        Some(Summary {
            samples: n,
            median_tok_s: (rates[(n - 1) / 2] + rates[n / 2]) / 2.0,
            last_completed_ms: newest.completed_ms,
            last_observed_ms: newest.observed_ms,
            timing: Timing::KimiStream,
        })
    }
}
