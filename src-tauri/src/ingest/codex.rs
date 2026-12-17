#[path = "codex/rollout.rs"]
mod rollout;
pub use rollout::{
    Binding, Continuity, Input, Last, PayloadEvidence, PayloadField, Total, replay_file,
};
pub(crate) use rollout::{Fact, Meter, PreviewLine, Role, Stream, preview_line, sync_batch};

#[path = "codex/projection.rs"]
mod projection;
pub(crate) use projection::{Action, project};

/// Decoded output evidence. `key` is source-wide, stable across paths and replays.
/// `output_tokens` is a known count, cumulative only for checkpoints and interval endpoints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Observation<'a> {
    pub key: &'a str,
    pub thread: &'a str,
    pub output_tokens: u64,
    pub evidence: Evidence<'a>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Evidence<'a> {
    /// An independent response; use its stable response identity as the observation key.
    Response,
    /// A `token_count` known to describe the same call as the referenced response.
    /// Never books separately; the response supplies the authoritative count.
    PairedResponse(&'a str),
    /// An independently proven increment without a response identity.
    Standalone,
    /// A cumulative count that alone says nothing about new output.
    Checkpoint,
    /// A cumulative endpoint with an explicit link to a comparable, continuous baseline.
    /// A cross-thread link must be backed by fork evidence. The Adapter is responsible for
    /// proving that a bookable interval is disjoint from the other bookable intervals.
    Interval {
        baseline: &'a str,
        /// `None`: overlap is unproven. `Some`: exact same-thread response keys included
        /// in the interval, empty only if independent of all observed responses.
        covered_responses: Option<&'a [&'a str]>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry<'a> {
    pub key: &'a str,
    pub thread: &'a str,
    pub response: Option<&'a str>,
    pub output_tokens: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pending<'a> {
    pub key: &'a str,
    pub reason: PendingReason<'a>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PendingReason<'a> {
    MissingResponse(&'a str),
    MissingBaseline(&'a str),
    InconsistentCoverage,
    UnprovenOverlap,
    CounterRollback,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct Normalized<'a> {
    pub entries: Vec<Entry<'a>>,
    pub pending: Vec<Pending<'a>>,
}

/// Recompute the known output entries and unresolved dependencies of a decoded batch plus
/// any retained evidence they need. A checkpoint is usable independently of whether the
/// interval ending there is ready to book. Nothing links consecutive records implicitly.
///
/// Pass one effective observation per key (identical replays may be repeated); replace
/// older evidence when it is refined. Use distinct keys for different facts from the same
/// record, such as its independently bookable increment and its cumulative checkpoint.
/// Keep pending observations and their checkpoints for a later call. This does not store
/// evidence or commit entries. Use the stable entry keys when handing results to the ledger.
pub fn normalize<'a>(observations: &[Observation<'a>]) -> Normalized<'a> {
    let mut result = Normalized::default();
    'observations: for (index, observation) in observations.iter().enumerate() {
        if observations[..index].contains(observation) {
            continue;
        }
        if let Evidence::PairedResponse(response) = observation.evidence {
            if response_for(observations, response, observation.thread).is_none() {
                result.pending.push(Pending {
                    key: observation.key,
                    reason: PendingReason::MissingResponse(response),
                });
            }
            continue;
        }
        let output_tokens = match observation.evidence {
            Evidence::Checkpoint => continue,
            Evidence::Interval {
                baseline,
                covered_responses,
            } => {
                let Some(start) = observations.iter().find(|candidate| {
                    candidate.key == baseline
                        && matches!(
                            candidate.evidence,
                            Evidence::Checkpoint | Evidence::Interval { .. }
                        )
                }) else {
                    result.pending.push(Pending {
                        key: observation.key,
                        reason: PendingReason::MissingBaseline(baseline),
                    });
                    continue;
                };
                let Some(mut remainder) =
                    observation.output_tokens.checked_sub(start.output_tokens)
                else {
                    result.pending.push(Pending {
                        key: observation.key,
                        reason: PendingReason::CounterRollback,
                    });
                    continue;
                };
                let Some(covered) = covered_responses else {
                    result.pending.push(Pending {
                        key: observation.key,
                        reason: PendingReason::UnprovenOverlap,
                    });
                    continue;
                };
                for (index, key) in covered.iter().enumerate() {
                    let Some(response) = response_for(observations, key, observation.thread) else {
                        result.pending.push(Pending {
                            key: observation.key,
                            reason: PendingReason::MissingResponse(key),
                        });
                        continue 'observations;
                    };
                    match remainder.checked_sub(response.output_tokens) {
                        Some(next) if !covered[..index].contains(key) => remainder = next,
                        _ => {
                            result.pending.push(Pending {
                                key: observation.key,
                                reason: PendingReason::InconsistentCoverage,
                            });
                            continue 'observations;
                        }
                    }
                }
                if remainder == 0 {
                    continue;
                }
                remainder
            }
            _ => observation.output_tokens,
        };
        result.entries.push(Entry {
            key: observation.key,
            thread: observation.thread,
            response: (observation.evidence == Evidence::Response).then_some(observation.key),
            output_tokens,
        });
    }
    result.entries.sort_unstable_by_key(|entry| entry.key);
    result
}

fn response_for<'a, 'input>(
    observations: &'input [Observation<'a>],
    key: &str,
    thread: &str,
) -> Option<&'input Observation<'a>> {
    observations.iter().find(|other| {
        other.key == key && other.thread == thread && other.evidence == Evidence::Response
    })
}
