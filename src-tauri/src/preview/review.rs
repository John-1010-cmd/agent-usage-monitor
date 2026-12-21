//! Evidence for independent calls is supplied by trusted Rust callers, never from a version label.
use std::collections::{BTreeMap, BTreeSet};

use super::{ImportTotals, Summary};
use crate::{
    codex, kimi,
    ledger::Ledger,
    sync::{Failure, Source, reason},
};

mod packaged;
mod responses;
mod steps;
pub use packaged::{Sample, sample};
pub use responses::codex;
pub use steps::kimi;

#[cfg(unix)]
pub enum Evidence<'a> {
    Kimi(kimi::nested::Profile<'a>, &'a [kimi::nested::Evidence]),
    Codex(&'a [codex::PayloadEvidence]),
}

/// The trusted caller selects one absolute, explicitly authorized file. Re-read the same
/// bounded snapshot through its path before returning; no cursor or source bytes escape.
#[cfg(unix)]
pub fn file(path: &std::path::Path, proof: Evidence<'_>) -> Result<Review, Failure> {
    use crate::kimi::wire_file::{MAX_BATCH_BYTES, Selection, unix::open_file};
    use std::{io::Read, os::unix::fs::MetadataExt, path::Path};
    let root = Path::new("/");
    let relative = path
        .strip_prefix(root)
        .map_err(|_| Failure::InvalidSelection)?;
    let selection = match proof {
        Evidence::Kimi(_, _) => Selection::Wire,
        Evidence::Codex(_) => {
            let name = relative
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix("rollout-"))
                .and_then(|name| name.strip_suffix(".jsonl"));
            if name.is_none_or(str::is_empty) {
                return Err(Failure::InvalidSelection);
            }
            Selection::Jsonl
        }
    };
    let read = || {
        let file =
            open_file(root, relative, selection).map_err(|e| reason(kimi::SyncError::Input(e)))?;
        let meta = file.metadata().map_err(|_| Failure::ReadFailed)?;
        if meta.len() > MAX_BATCH_BYTES as u64 {
            return Err(Failure::PreviewLimit);
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(meta.len() + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::ReadFailed)?;
        if bytes.len() as u64 != meta.len() {
            return Err(Failure::FileChanged);
        }
        Ok((meta.dev(), meta.ino(), bytes))
    };
    let snapshot = read()?;
    let review = match proof {
        Evidence::Kimi(profile, steps) => kimi(&snapshot.2, profile, steps),
        Evidence::Codex(responses) => codex(&snapshot.2, responses),
    };
    if snapshot != read().map_err(|_| Failure::FileChanged)? {
        return Err(Failure::FileChanged);
    }
    Ok(review)
}

pub struct Review {
    pub summary: Summary,
    pub with_model: usize,
    pub timed: usize,
    conflicts: Vec<String>,
    facts: Facts,
}

impl Review {
    fn source(&self) -> Source {
        match self.facts {
            Facts::Kimi(_) => Source::Kimi,
            Facts::Codex(_) => Source::Codex,
        }
    }

    fn keys(&self) -> impl Iterator<Item = &str> {
        let (steps, responses) = match &self.facts {
            Facts::Kimi(steps) => (steps.as_slice(), &[][..]),
            Facts::Codex(responses) => (&[][..], responses.as_slice()),
        };
        steps
            .iter()
            .filter_map(|fact| match fact {
                kimi::Fact::Step { step, .. } => Some(step.key.as_str()),
                _ => None,
            })
            .chain(responses.iter().filter_map(|(key, fact)| match fact {
                codex::Fact::Meter(m) if m.role == codex::Role::Response => Some(key.as_str()),
                _ => None,
            }))
    }

    fn replays_conflict(&self, reviews: &[Self]) -> bool {
        let blocked: BTreeSet<_> = reviews
            .iter()
            .filter(|other| self.source() == other.source())
            .flat_map(|other| &other.conflicts)
            .map(String::as_str)
            .collect();
        self.keys().any(|key| blocked.contains(key))
    }
}

pub(crate) enum Facts {
    Kimi(Vec<kimi::Fact>),
    Codex(Vec<(String, codex::Fact)>),
}

fn failed(error: crate::ledger::Error) -> Failure {
    reason(kimi::SyncError::Ledger(error))
}

fn project(
    ledger: &Ledger,
    reviews: &[Review],
) -> Result<(Ledger, crate::ledger::PreviewEpoch), Failure> {
    if reviews.is_empty() {
        return Err(Failure::InvalidSelection);
    }
    if reviews.len() > 8 {
        return Err(Failure::PreviewLimit);
    }
    if reviews
        .iter()
        .any(|review| review.replays_conflict(reviews))
    {
        return Err(Failure::Conflict);
    }
    let (copy, epoch) = ledger.preview_copy().map_err(failed)?;
    copy.limit_scan_storage().map_err(failed)?;
    copy.project_file(|projection| {
        for review in reviews {
            projection.review(&review.facts).map_err(failed)?;
        }
        Ok(())
    })?;
    Ok((copy, epoch))
}

/// Compare up to eight bounded snapshots against one ledger epoch. No plan can be confirmed.
/// The per-input summaries include unresolved evidence; only proven calls enter the comparison.
pub fn compare(
    ledger: &Ledger,
    reviews: &[Review],
) -> Result<BTreeMap<Source, ImportTotals>, Failure> {
    Ok(audit(ledger, reviews)?
        .into_iter()
        .map(|(source, report)| (source, report.changes))
        .collect())
}

/// Input multiplicity and ledger effects use different denominators. Only
/// independently attested, conflict-free meters are counted as accepted.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Audit {
    pub snapshots: usize,
    pub accepted_meters: usize,
    pub folded_within: usize,
    /// Additional occurrences after folding within each snapshot.
    pub repeated_across: usize,
    pub distinct_keys: usize,
    /// Keys already present with an identical projected ledger row.
    pub unchanged: usize,
    pub changes: ImportTotals,
}

/// Read-only and aggregate-only. Check all keys against the same ledger epoch,
/// even when replay caused no writes and the touched-row index is empty.
pub fn audit(ledger: &Ledger, reviews: &[Review]) -> Result<BTreeMap<Source, Audit>, Failure> {
    let (copy, epoch) = project(ledger, reviews)?;
    let mut result = BTreeMap::new();
    for review in reviews {
        let source = review.source();
        if result.contains_key(&source) {
            continue;
        }
        let mut audit = Audit::default();
        let mut keys = BTreeSet::new();
        for snapshot in reviews.iter().filter(|r| r.source() == source) {
            audit.snapshots += 1;
            audit.folded_within += snapshot.summary.folded;
            for key in snapshot.keys() {
                if !keys.insert(key) {
                    audit.repeated_across += 1;
                }
            }
        }
        audit.distinct_keys = keys.len();
        audit.accepted_meters = keys.len() + audit.folded_within + audit.repeated_across;
        for key in keys {
            let before = ledger.get(source.name(), key).map_err(failed)?;
            if before.is_some() && before == copy.get(source.name(), key).map_err(failed)? {
                audit.unchanged += 1;
            }
        }
        audit.changes = ImportTotals {
            source_pending: copy.preview_pending(source).map_err(failed)?,
            ..ImportTotals::default()
        };
        ledger
            .visit_preview_changes(&copy, &epoch, source.name(), |change| {
                audit.changes.include(&change)
            })
            .map_err(failed)?;
        result.insert(source, audit);
    }
    ledger.check_preview_epoch(&epoch).map_err(failed)?;
    Ok(result)
}
