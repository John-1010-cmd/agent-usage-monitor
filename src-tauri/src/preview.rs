//! In-memory JSONL diagnostics and separate, ledger-relative rehearsals of selected files.
use serde::{Serialize, Serializer};
use std::collections::BTreeMap;

mod file;
pub mod review;
mod sample;
mod scan;
pub use file::{Change, FilePreview, FilesPreview, ImportTotals, file, files, plan_import};
pub(crate) use file::{MAX_IMPORT_BYTES, MAX_IMPORT_FILES, PreparedFile};
pub use sample::{SamplePreview, sample};
pub use scan::{
    MultiScanReport, ScanCoverage, ScanProgress, ScanReport, ScanTotals, ScannedFile,
    ScannedSource, scan, scan_files,
};

use crate::{
    codex,
    kimi::{self, nested},
    pricing::Tokens,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Pending {
    UnpairedModel,
    UnpairedCount,
    CounterRollback,
    CoverageGap,
    MissingEvidence,
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Gap {
    InvalidRecord,
    TooLarge,
    PartialTail,
    WindowLimit,
}

fn exceeds_window(bytes: &[u8]) -> bool {
    bytes.len() > kimi::wire_file::MAX_BATCH_BYTES
        || bytes
            .split_inclusive(|b| *b == b'\n')
            .nth(kimi::wire_file::MAX_LINES)
            .is_some()
}

fn line_text(bytes: &[u8]) -> Result<&str, Gap> {
    let body = bytes.strip_suffix(b"\n").ok_or(Gap::PartialTail)?;
    let body = body.strip_suffix(b"\r").unwrap_or(body);
    if body.len() > kimi::wire_file::MAX_LINE_BYTES {
        return Err(Gap::TooLarge);
    }
    std::str::from_utf8(body).map_err(|_| Gap::InvalidRecord)
}

fn decimal<S: Serializer>(value: &Option<u128>, s: S) -> Result<S::Ok, S::Error> {
    value.map(|n| n.to_string()).serialize(s)
}

#[derive(Default, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub ready: usize,
    #[serde(serialize_with = "decimal")]
    pub known_tokens: Option<u128>,
    pub incomplete: usize,
    pub folded: usize,
    pub pending: BTreeMap<Pending, usize>,
    pub uncovered: BTreeMap<Gap, usize>,
}

impl Summary {
    fn count(&mut self, tokens: &Tokens) {
        match tokens.known_total() {
            Ok((total, complete)) => {
                self.ready += 1;
                self.incomplete += usize::from(!complete);
                *self.known_tokens.get_or_insert(0) += u128::from(total);
            }
            Err(_) => self.gap(Gap::InvalidRecord),
        }
    }

    fn hold(&mut self, reason: Pending) {
        *self.pending.entry(reason).or_default() += 1;
    }

    fn gap(&mut self, reason: Gap) {
        *self.uncovered.entry(reason).or_default() += 1;
    }
}

/// The caller attests identity by one-based line in this exact snapshot, not by order or amount.
pub fn kimi(
    bytes: &[u8],
    profile: nested::Profile<'_>,
    mut evidence: impl FnMut(usize) -> Option<nested::Evidence>,
) -> Summary {
    let mut result = Summary::default();
    if exceeds_window(bytes) {
        result.gap(Gap::WindowLimit);
        return result;
    }
    let mut steps = BTreeMap::new();
    let mut hints = std::collections::BTreeSet::new();
    for (index, bytes) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        let text = match line_text(bytes) {
            Ok(text) => text,
            Err(reason) => {
                result.gap(reason);
                continue;
            }
        };
        let mut missing = None;
        let fact = nested::decode(text, profile, |kind| {
            let binding = evidence(index + 1);
            if binding.is_none() {
                missing = Some(if kind == kimi::Kind::UsageRecord {
                    Pending::UnpairedModel
                } else {
                    Pending::MissingEvidence
                });
            }
            binding
        });
        match fact {
            Some(kimi::Fact::Step { step, usage, .. }) => {
                steps.entry(step.key).or_insert_with(Vec::new).push(usage);
            }
            Some(kimi::Fact::Alias { step, .. }) => {
                hints.insert(step.key);
            }
            Some(kimi::Fact::Ignore) => (),
            _ => match missing {
                Some(reason) => result.hold(reason),
                None => result.gap(Gap::InvalidRecord),
            },
        }
    }
    for key in hints {
        if !steps.contains_key(&key) {
            result.hold(Pending::UnpairedModel);
        }
    }
    for group in steps.values() {
        let (first, repeats) = group.split_first().unwrap();
        if repeats.iter().all(|usage| usage == first) {
            result.folded += repeats.len();
            result.count(&first.tokens);
        } else {
            result.hold(Pending::Conflict);
        }
    }
    result
}

/// Uses the rollout decoder and the same identity merges and projections as the ledger.
/// No cumulative amount is eligible without an explicit interval and coverage proof.
pub fn codex(bytes: &[u8], mut binding: impl FnMut(usize) -> Option<codex::Binding>) -> Summary {
    use codex::{Action, Fact, PreviewLine};
    let mut result = Summary::default();
    if exceeds_window(bytes) {
        result.gap(Gap::WindowLimit);
        return result;
    }
    let mut thread = None;
    let mut segment = None;
    let mut groups = BTreeMap::new();
    for (index, bytes) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        let line = line_text(bytes).map(|text| {
            codex::preview_line(text, &mut thread, segment.as_deref(), || binding(index + 1))
        });
        match line {
            Ok(PreviewLine::Decoded {
                facts,
                unbound_last,
            }) => {
                if unbound_last {
                    result.hold(Pending::UnpairedCount);
                }
                for (key, fact) in facts {
                    groups.entry(key).or_insert_with(Vec::new).push(fact);
                }
            }
            Ok(PreviewLine::Unbound { count }) => result.hold(if count {
                Pending::UnpairedCount
            } else {
                Pending::MissingEvidence
            }),
            Ok(PreviewLine::Invalid) | Err(_) => {
                result.gap(line.err().unwrap_or(Gap::InvalidRecord));
                segment = Some(index.to_string());
            }
        }
    }

    let mut facts = BTreeMap::new();
    for (key, group) in groups {
        let mut group = group.into_iter();
        let first = group.next().unwrap();
        let repeats = group.len();
        if let Some(merged) = group.try_fold(first, |fact, incoming| fact.merge(incoming)) {
            if matches!(merged, Fact::Meter(_)) {
                result.folded += repeats;
            }
            facts.insert(key, merged);
        } else {
            result.hold(Pending::Conflict);
        }
    }
    for (key, fact) in &facts {
        let Fact::Meter(meter) = fact else { continue };
        let inputs = fact
            .prerequisites()
            .into_iter()
            .filter_map(|id| facts.get(id).map(|v| (id.to_owned(), v.clone())))
            .collect();
        match codex::project(key, meter, &inputs) {
            Action::Book { output, .. } => result.count(&meter.tokens(output)),
            Action::CounterRollback => result.hold(Pending::CounterRollback),
            Action::CoverageGap => result.hold(Pending::CoverageGap),
            Action::Hold(_) => result.hold(Pending::MissingEvidence),
            Action::NoEntry => (),
        }
    }
    result
}
