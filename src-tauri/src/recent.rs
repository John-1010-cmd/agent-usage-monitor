//! Ephemeral completion statistics for explicit, trusted passes. No replay from history.
use std::{collections::BTreeMap, time::SystemTime};

use crate::{
    ledger::{Candidate, Ledger},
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

struct Sample {
    key: String,
    completed_ms: i64,
    observed_ms: i64,
    rate: f64,
}

#[derive(Default)]
struct Newest(Vec<Sample>);

impl Newest {
    fn push(&mut self, sample: Sample) {
        self.0.push(sample);
        self.0.sort_unstable_by(|a, b| {
            b.completed_ms
                .cmp(&a.completed_ms)
                .then_with(|| a.key.cmp(&b.key))
        });
        self.0.truncate(MAX_SAMPLES);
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

impl Observation {
    pub(crate) fn inserted(&mut self, event: &Candidate, generation_ms: Option<u64>) {
        let (Some((since, start)), Some(at), Some(output), Some(duration)) = (
            self.interval,
            event.occurred_at_ms,
            event.tokens.output,
            generation_ms,
        ) else {
            return;
        };
        if output == 0 || duration < 100 || at <= since || at > start || at <= start - WINDOW_MS {
            return;
        }
        self.terminals.push(Sample {
            key: event.key.clone(),
            completed_ms: at,
            observed_ms: start,
            rate: output as f64 * 1000.0 / duration as f64,
        });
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
        self.samples.0.retain(|s| s.completed_ms > now - WINDOW_MS);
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
                for mut sample in observation.terminals.0.drain(..) {
                    sample.observed_ms = now;
                    self.samples.push(sample);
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
        self.tick(now)?;
        if source.is_some_and(|s| s != Source::Kimi) {
            return None;
        }
        let newest = self.samples.0.first()?;
        let mut rates: Vec<_> = self.samples.0.iter().map(|s| s.rate).collect();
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
