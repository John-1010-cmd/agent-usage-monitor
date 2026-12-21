//! One poll of explicitly supplied synthetic roots. Only durable cursors survive restart.
use crate::{
    discovery::{self, Area, Roots},
    ledger::Ledger,
    live::Live,
    monitor::{ResponseKey, Signal, SignalKind, SourceProgress, Tool},
    recent::{Pass, Recent},
    sync::{Control, Outcome, Source},
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, UNIX_EPOCH},
};
mod evidence;
pub(crate) mod status;
pub(crate) use evidence::Evidence;

pub struct Round {
    pub sources: Vec<SourceProgress>,
    pub signals: Vec<Signal>,
    pub changed: bool,
    observed_ms: i64,
    clock_break: bool,
    recovered_cancellations: Vec<ResponseKey>,
    interrupted: BTreeSet<Tool>,
}

impl Round {
    fn interrupt(&mut self, source: Source) {
        self.interrupted.insert(match source {
            Source::Kimi => Tool::Kimi,
            Source::Codex => Tool::Codex,
            Source::Claude => Tool::Claude,
            Source::AntigravityApp => Tool::AntigravityApp,
            Source::AntigravityIde => Tool::AntigravityIde,
        });
    }

    /// Deliver this poll once, after checking its keys against the durable ledger.
    pub fn publish_live(&mut self, live: &mut Live, persisted: &[ResponseKey]) {
        if std::mem::take(&mut self.clock_break) {
            live.interrupt();
        }
        for key in self.recovered_cancellations.drain(..) {
            live.retire(&key);
        }
        for source in std::mem::take(&mut self.interrupted) {
            live.break_counts(source);
        }
        live.observe_reconciled(self.observed_ms, persisted, self.signals.drain(..));
    }
}

struct Cut {
    through: u64,
    partial: bool,
}

pub struct Collector<'db> {
    ledger: &'db Ledger,
    recent: Recent<'db>,
    kimi: PathBuf,
    codex: PathBuf,
    anchors: BTreeMap<(Source, String), Cut>,
    interrupted: bool,
    last_ms: Option<i64>,
}

impl<'db> Collector<'db> {
    pub fn new(ledger: &'db Ledger, kimi: PathBuf, codex: PathBuf) -> Self {
        Self {
            ledger,
            recent: Recent::new(ledger),
            kimi,
            codex,
            anchors: BTreeMap::new(),
            interrupted: false,
            last_ms: None,
        }
    }
    pub fn recent(&self) -> &Recent<'db> {
        &self.recent
    }
    pub fn reset(&mut self) {
        self.recent.reset();
        // Keep the previously trusted cursors for one catch-up poll. Only a
        // cancellation on the same file and cursor can cross the interruption.
        self.interrupted = true;
        self.last_ms = None;
    }
    pub(crate) fn clock_interrupted(&self, now_ms: i64) -> bool {
        self.last_ms
            .is_some_and(|last| now_ms < last || now_ms.saturating_sub(last) > 10_000)
    }

    pub fn poll(
        &mut self,
        now_ms: i64,
        cancel: &AtomicBool,
        progress: impl FnMut(&[SourceProgress]),
    ) -> Round {
        self.poll_with_clock(now_ms, || now_ms, cancel, progress)
    }

    pub(crate) fn poll_with_clock(
        &mut self,
        tick_ms: i64,
        clock: impl Fn() -> i64,
        cancel: &AtomicBool,
        mut progress: impl FnMut(&[SourceProgress]),
    ) -> Round {
        let cancelled = || cancel.load(Ordering::Acquire);
        let discovery = if cancelled() {
            discovery::Discovery::default()
        } else {
            discovery::discover(Roots {
                kimi: Some(&self.kimi),
                codex: Some(&self.codex),
            })
        };
        // The timer tick precedes discovery. Sample after freezing the file horizons
        // so an append during enumeration cannot appear to come from the future.
        let now_ms = clock();
        // Discovery may span a clock change or a long stall. Use the frozen
        // horizon's observation time for continuity and the next poll's baseline.
        let clock_break = std::mem::take(&mut self.interrupted)
            || now_ms < tick_ms
            || self.clock_interrupted(now_ms);
        if clock_break {
            self.recent.reset();
        }
        self.last_ms = Some(now_ms);
        let prior = std::mem::take(&mut self.anchors);
        let mut evidence: Vec<_> = discovery
            .files()
            .iter()
            .map(|file| {
                let source = if file.area() == Area::Kimi {
                    Source::Kimi
                } else {
                    Source::Codex
                };
                let key = (source, file.stream().to_owned());
                Evidence {
                    observed: (file.area() != Area::Archive && prior.contains_key(&key))
                        .then_some(now_ms),
                    cancellations_only: clock_break,
                    signals: Vec::new(),
                }
            })
            .collect();
        let mut scan = status::Scan::begin(self.ledger, &discovery);
        if !cancelled() {
            progress(&scan.states);
        }
        let complete = scan.states.each_ref().map(|s| s.problem.is_none());
        let update = RefCell::new(|source, lines, gaps, finished| {
            scan.committed(source, lines, gaps, finished);
            progress(&scan.states);
        });
        let mut files: Vec<_> = discovery
            .files()
            .iter()
            .zip(&mut evidence)
            .map(|(f, e)| {
                let mut selected = f.alpha(e);
                selected.control = Some(Control {
                    allow_success: complete[usize::from(f.area() != Area::Kimi)],
                    cancel,
                    progress: &update,
                });
                selected
            })
            .collect();
        let report = self.recent.sync_once(&mut files, Pass::Follow, || {
            UNIX_EPOCH + Duration::from_millis(clock().max(0) as u64)
        });
        drop(files);
        let stopped = cancelled();
        let mut round = Round {
            sources: scan.finish(&discovery, &report.kimi, &report.codex, stopped),
            signals: Vec::new(),
            changed: false,
            observed_ms: now_ms,
            clock_break,
            recovered_cancellations: Vec::new(),
            interrupted: BTreeSet::new(),
        };
        for (source, result) in [(Source::Kimi, report.kimi), (Source::Codex, report.codex)] {
            let effects = result.effects();
            round.changed |= effects.inserted + effects.corrected + effects.removed > 0;
            if stopped || result.completion_failure.is_some() {
                continue;
            }
            for file in result.files {
                if !matches!(file.outcome, Outcome::ReadThrough | Outcome::AwaitingLine) {
                    continue;
                }
                let candidate = &discovery.files()[file.index];
                let Some(through) = file.through else {
                    continue;
                };
                if candidate.area() == Area::Archive {
                    continue;
                }
                let key = (source, candidate.stream().to_owned());
                let previous = prior
                    .get(&key)
                    .filter(|cut| cut.through == through - file.confirmed_bytes);
                if let Some(cut) = previous {
                    let staged = &mut evidence[file.index].signals;
                    // A gap or a repaired tail may hide a counter reset. Explicit
                    // cancellations and ends in committed lines still retire their keys.
                    if file.flagged_lines > 0 || (cut.partial && file.confirmed_lines != 0) {
                        round.interrupt(source);
                        staged.retain(|s| matches!(s.kind, SignalKind::End | SignalKind::Cancel));
                    }
                    if clock_break {
                        round
                            .recovered_cancellations
                            .extend(staged.drain(..).map(|s| s.key));
                    } else {
                        round.signals.append(staged);
                    }
                } else if prior.contains_key(&key) {
                    round.interrupt(source);
                }
                let partial = file.outcome == Outcome::AwaitingLine;
                if !partial || previous.is_some() {
                    self.anchors.insert(key, Cut { through, partial });
                }
            }
        }
        // A missing, replaced or failed stream invalidates its previous segment.
        // Response keys carry a source but not a filename, so scope the break
        // to that source. Persisted historical gaps must not reset every poll.
        for key in prior.keys() {
            if !self.anchors.contains_key(key) {
                round.interrupt(key.0);
            }
        }
        if stopped {
            self.reset();
        }
        round
    }
}
