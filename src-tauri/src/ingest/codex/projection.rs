use std::collections::BTreeMap;

use super::{Continuity, Evidence, Fact, Meter, Observation, PendingReason, Role, normalize};

fn fill<T: Eq + Clone>(old: &mut Option<T>, incoming: &Option<T>) -> Option<()> {
    match (&*old, incoming) {
        (Some(a), Some(b)) if a != b => return None,
        (None, Some(value)) => *old = Some(value.clone()),
        _ => (),
    }
    Some(())
}

impl Fact {
    pub(crate) fn merge(&self, incoming: Self) -> Option<Self> {
        if let (Self::Meter(old), Self::Meter(new)) = (self, &incoming)
            && old.role == Role::Response
            && new.role == Role::Response
        {
            if old.thread != new.thread || old.output != new.output {
                return None;
            }
            let mut merged = old.clone();
            fill(&mut merged.turn, &new.turn)?;
            fill(&mut merged.model, &new.model)?;
            fill(&mut merged.occurred_at_ms, &new.occurred_at_ms)?;
            fill(&mut merged.total_input, &new.total_input)?;
            fill(&mut merged.cache_read, &new.cache_read)?;
            merged.tokens(merged.output).known_total().ok()?;
            return Some(Self::Meter(merged));
        }
        if self.extends(&incoming) {
            Some(self.clone())
        } else if incoming.extends(self) {
            Some(incoming)
        } else {
            None
        }
    }

    /// A missing exact cover can be filled, never replaced by an incompatible cover or lost on replay.
    fn extends(&self, earlier: &Self) -> bool {
        if self == earlier {
            return true;
        }
        let Self::Meter(mut weaker) = self.clone() else {
            return false;
        };
        if let Role::Interval {
            covered_responses, ..
        } = &mut weaker.role
            && covered_responses.take().is_some()
        {
            &Self::Meter(weaker) == earlier
        } else {
            false
        }
    }

    pub(crate) fn prerequisites(&self) -> Vec<&str> {
        let Fact::Meter(meter) = self else {
            return vec![];
        };
        match &meter.role {
            Role::Paired(response) => vec![response],
            Role::Interval {
                baseline,
                continuity,
                covered_responses,
            } => {
                let mut keys = vec![baseline.as_str()];
                if let Continuity::Boundaries { parent, child } = continuity {
                    keys.extend([parent.as_str(), child.as_str()]);
                }
                keys.extend(covered_responses.iter().flatten().map(String::as_str));
                keys
            }
            _ => vec![],
        }
    }
}

pub(crate) enum Action {
    Book { output: u64, response: bool },
    Hold(String),
    CoverageGap,
    CounterRollback,
    NoEntry,
}

pub(crate) fn project(key: &str, target: &Meter, inputs: &BTreeMap<String, Fact>) -> Action {
    let mut observations = Vec::new();
    let coverage;
    let evidence = match &target.role {
        Role::Response => Evidence::Response,
        Role::Independent => Evidence::Standalone,
        Role::Checkpoint => return Action::NoEntry,
        Role::Paired(response) => Evidence::PairedResponse(response),
        Role::Interval {
            baseline,
            continuity,
            covered_responses,
        } => {
            if let Some(Fact::Meter(start)) = inputs.get(baseline)
                && matches!(start.role, Role::Checkpoint | Role::Interval { .. })
            {
                if start.segment != target.segment {
                    return Action::CoverageGap;
                }
                if let Err(dependency) =
                    continuous(continuity, &start.thread, &target.thread, inputs)
                {
                    return Action::Hold(dependency.into());
                }
                observations.push(Observation {
                    key: baseline,
                    thread: &start.thread,
                    output_tokens: start.output,
                    evidence: Evidence::Checkpoint,
                });
            }
            coverage = covered_responses
                .as_ref()
                .map(|keys| keys.iter().map(String::as_str).collect::<Vec<_>>());
            Evidence::Interval {
                baseline,
                covered_responses: coverage.as_deref(),
            }
        }
    };
    for (id, input) in inputs {
        if let Fact::Meter(response) = input
            && response.role == Role::Response
        {
            observations.push(Observation {
                key: id,
                thread: &response.thread,
                output_tokens: response.output,
                evidence: Evidence::Response,
            });
        }
    }
    observations.push(Observation {
        key,
        thread: &target.thread,
        output_tokens: target.output,
        evidence,
    });
    let result = normalize(&observations);
    if let Some(p) = result.pending.iter().find(|p| p.key == key) {
        let reason = match p.reason {
            PendingReason::MissingResponse(id) | PendingReason::MissingBaseline(id) => id,
            PendingReason::CounterRollback => return Action::CounterRollback,
            PendingReason::InconsistentCoverage => "inconsistent_coverage",
            PendingReason::UnprovenOverlap => "unproven_overlap",
        };
        Action::Hold(reason.into())
    } else if let Some(entry) = result.entries.iter().find(|entry| entry.key == key) {
        Action::Book {
            output: entry.output_tokens,
            response: entry.response.is_some(),
        }
    } else {
        Action::NoEntry
    }
}

fn continuous<'a>(
    proof: &'a Continuity,
    start: &str,
    end: &str,
    inputs: &BTreeMap<String, Fact>,
) -> Result<(), &'a str> {
    let valid = match proof {
        Continuity::SameThread => start == end,
        Continuity::AttestedFork { parent_thread } => parent_thread == start && start != end,
        Continuity::Boundaries { parent, child } => {
            let Some(Fact::Boundary { thread: p, turn: a }) = inputs.get(parent) else {
                return Err(parent);
            };
            let Some(Fact::Boundary { thread: c, turn: b }) = inputs.get(child) else {
                return Err(child);
            };
            p == start && c == end && p != c && a == b
        }
    };
    if valid {
        Ok(())
    } else {
        Err("unproven_continuity")
    }
}
