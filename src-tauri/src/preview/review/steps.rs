use std::collections::BTreeMap;

use super::{Facts, Review};
use crate::{
    kimi::{
        Fact,
        nested::{self, Evidence, Profile, Request, Step},
    },
    preview::{Gap, Pending, Summary, exceeds_window, line_text},
};

/// Proofs are scoped to `profile.session`. Only IndependentWithModel opts into the
/// terminal's direct model field. A ModelFor proof needs a line binding and is ignored here.
pub fn kimi(bytes: &[u8], profile: Profile<'_>, independent: &[Evidence]) -> Review {
    let mut summary = Summary::default();
    let mut conflicts = Vec::new();
    if exceeds_window(bytes) {
        summary.gap(Gap::WindowLimit);
        return Review {
            summary,
            with_model: 0,
            timed: 0,
            conflicts,
            facts: Facts::Kimi(vec![]),
        };
    }
    let session_known = crate::kimi::valid_identifier(profile.session);
    let mut groups = BTreeMap::new();
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        let text = match line_text(line) {
            Ok(text) => text,
            Err(reason) => {
                summary.gap(reason);
                continue;
            }
        };
        let mut missing = None;
        let fact = nested::decode_with(text, profile, |request| {
            missing = Some(match request {
                Request::Hint => Pending::UnpairedModel,
                Request::Terminal { step, has_model } => {
                    if session_known && let Some(proof) = attest(step, has_model, independent) {
                        return Some(proof);
                    }
                    Pending::MissingEvidence
                }
            });
            None
        });
        match fact {
            Some(Fact::Step { step, usage, .. }) => {
                let (_, group) = groups
                    .entry(step.key.clone())
                    .or_insert_with(|| (step, Vec::new()));
                group.push(usage);
            }
            Some(Fact::Ignore) => (),
            _ => match missing {
                Some(reason) => summary.hold(reason),
                None => summary.gap(Gap::InvalidRecord),
            },
        }
    }
    let mut facts = Vec::new();
    let mut with_model = 0;
    let mut timed = 0;
    for (step, mut group) in groups.into_values() {
        let usage = group.pop().unwrap();
        if group.iter().any(|other| *other != usage) {
            summary.hold(Pending::Conflict);
            conflicts.push(step.key);
            continue;
        }
        summary.folded += group.len();
        summary.count(&usage.tokens);
        with_model += usize::from(usage.model.is_some());
        timed += usize::from(
            usage.occurred_at_ms.is_some()
                && crate::recent::generation_sample(usage.tokens.output, usage.generation_ms)
                    .is_some(),
        );
        facts.push(Fact::Step {
            turn: None,
            step,
            usage,
        });
    }
    Review {
        summary,
        with_model,
        timed,
        conflicts,
        facts: Facts::Kimi(facts),
    }
}

fn attest(step: &Step, has_model: bool, proofs: &[Evidence]) -> Option<Evidence> {
    let mut independent = false;
    for proof in proofs {
        match proof {
            Evidence::IndependentWithModel(target) if target == step && has_model => {
                return Some(Evidence::IndependentWithModel(step.clone()));
            }
            Evidence::Independent(target) | Evidence::IndependentWithModel(target)
                if target == step =>
            {
                independent = true;
            }
            _ => (),
        }
    }
    independent.then(|| Evidence::Independent(step.clone()))
}
