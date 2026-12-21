use std::collections::BTreeMap;

use super::{Facts, Review, Summary};
use crate::{
    codex::{Action, Fact, PayloadEvidence, PreviewLine, Role, project},
    preview::{Gap, Pending, exceeds_window, line_text},
};

/// Only independently attested payloads can establish a response. A task duration or
/// time to first token does not establish a response generation interval.
pub fn codex(bytes: &[u8], independent: &[PayloadEvidence]) -> Review {
    let mut summary = Summary::default();
    let mut groups = BTreeMap::new();
    let mut facts = Vec::new();
    let mut thread = None;
    if exceeds_window(bytes) {
        summary.gap(Gap::WindowLimit);
    } else {
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            let text = match line_text(line) {
                Ok(text) => text,
                Err(reason) => {
                    thread = None;
                    summary.gap(reason);
                    continue;
                }
            };
            match PreviewLine::review(text, &mut thread, independent) {
                PreviewLine::Decoded { facts: decoded, .. } => {
                    for (key, fact) in decoded {
                        match &fact {
                            // Include parent evidence in the same ledger conflict
                            // checks as replay. It never contributes a meter.
                            Fact::Fork { .. } => facts.push((key, fact)),
                            Fact::Meter(m) if m.role == Role::Response => {
                                groups.entry(key).or_insert_with(Vec::new).push(fact);
                            }
                            _ => {}
                        }
                    }
                }
                PreviewLine::Unbound { count: true } => summary.hold(Pending::UnpairedCount),
                PreviewLine::Unbound { count: false } => summary.hold(Pending::MissingEvidence),
                PreviewLine::Invalid => summary.gap(Gap::InvalidRecord),
            }
        }
    }

    let mut conflicts = Vec::new();
    let mut with_model = 0;
    for (key, group) in groups {
        let mut group = group.into_iter();
        let first = group.next().unwrap();
        let repeats = group.len();
        let Some(Fact::Meter(meter)) = group.try_fold(first, |fact, incoming| fact.merge(incoming))
        else {
            summary.hold(Pending::Conflict);
            conflicts.push(key);
            continue;
        };
        let Action::Book {
            output,
            response: true,
        } = project(&key, &meter, &BTreeMap::new())
        else {
            summary.hold(Pending::MissingEvidence);
            continue;
        };
        summary.count(&meter.tokens(output));
        summary.folded += repeats;
        with_model += usize::from(meter.model.is_some());
        facts.push((key, Fact::Meter(meter)));
    }
    Review {
        summary,
        with_model,
        timed: 0,
        conflicts,
        facts: Facts::Codex(facts),
    }
}
