use std::ops::ControlFlow;

use crate::{
    kimi::{SyncError, wire_file::Stage},
    ledger::{Effects, Ledger},
    sync::{Failure, FileReport, Outcome, SelectedFile, Source, Status, reason},
};

/// Tentative byte positions within the frozen file. Only the final report is verified.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScanProgress {
    pub start: u64,
    pub through: u64,
    pub horizon: u64,
    pub complete_lines: u64,
    pub flagged_lines: u64,
}

impl ScanProgress {
    pub(super) fn from_batch(report: &FileReport) -> Self {
        let through = report.through.expect("completed batch has an offset");
        Self {
            start: through - report.confirmed_bytes,
            through,
            horizon: report.horizon.expect("completed batch has a horizon"),
            complete_lines: report.confirmed_lines,
            flagged_lines: report.flagged_lines,
        }
    }

    pub fn remaining_bytes(&self) -> u64 {
        self.horizon - self.through
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanTotals {
    pub records: u64,
    #[serde(serialize_with = "super::decimal")]
    pub known_tokens: Option<u128>,
    pub incomplete: u64,
    pub with_model: u64,
    /// Count a frozen zero charge as estimated. A rate alone is insufficient.
    pub estimated: u64,
}

impl ScanTotals {
    pub(super) fn include(&mut self, row: &crate::ledger::Row) -> Result<(), crate::ledger::Error> {
        let (total, complete) = row
            .tokens
            .known_total()
            .map_err(|_| crate::ledger::Error::PreviewConflict)?;
        self.records += 1;
        *self.known_tokens.get_or_insert(0) += u128::from(total);
        self.incomplete += u64::from(!complete);
        self.with_model += u64::from(row.raw_model.is_some());
        self.estimated += u64::from(row.charge.is_some());
        Ok(())
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct ScanReport {
    pub progress: ScanProgress,
    pub outcome: Outcome,
    /// May also be true with AwaitingLine if an append completed the original tail.
    pub appended: bool,
    pub effects: Effects,
    /// Earlier isolation records associated with this file's durable checkpoint.
    pub prior_isolated: u64,
    /// All pending measurements for this source in the projected ledger, not just this file.
    pub source_pending: u64,
    pub added: ScanTotals,
    /// Final values for rows that existed before the scan. Not additional tokens.
    pub corrected: ScanTotals,
    pub removed: ScanTotals,
}

impl ScanReport {
    /// File progress is independent from gaps and unresolved measurements.
    pub fn needs_review(&self) -> bool {
        self.outcome != Outcome::ReadThrough
            || self.progress.flagged_lines > 0
            || self.prior_isolated > 0
            || self.source_pending > 0
    }
}

/// Read-only. A progress callback may stop the scan; no prepared batches are retained.
pub fn scan(
    ledger: &Ledger,
    selection: SelectedFile<'_>,
    mut progress: impl FnMut(ScanProgress) -> ControlFlow<()>,
) -> Result<ScanReport, Failure> {
    let source = selection.source();
    let mut report = scan_files(ledger, vec![selection], |_, p| progress(p))?;
    let mut summary = std::mem::take(report.source_mut(source));
    let file = summary.files.pop().expect("one selection");
    if let Outcome::Failed(error) = file.outcome {
        return Err(error);
    }
    Ok(ScanReport {
        progress: file.progress.expect("completed scan"),
        outcome: file.outcome,
        appended: file.appended,
        effects: file.effects,
        prior_isolated: file.prior_isolated.expect("verified checkpoint"),
        source_pending: summary.pending.expect("projected source"),
        added: summary.added,
        corrected: summary.corrected,
        removed: summary.removed,
    })
}

#[derive(Debug, Eq, PartialEq)]
pub struct ScannedFile {
    /// Zero-based position in the selection. Not a path or a stream identifier.
    pub index: usize,
    /// Absent on rejection, even if earlier batches emitted tentative progress.
    pub progress: Option<ScanProgress>,
    /// Isolation records associated with the durable checkpoint, not newly flagged lines.
    pub prior_isolated: Option<u64>,
    pub outcome: Outcome,
    pub appended: bool,
    pub effects: Effects,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct ScannedSource {
    pub files: Vec<ScannedFile>,
    /// All outstanding measurements for this source, including old ones. None if no file was included.
    pub pending: Option<u64>,
    pub added: ScanTotals,
    /// Final values of pre-existing rows, not extra usage.
    pub corrected: ScanTotals,
    /// Old values of rows retired by the projection.
    pub removed: ScanTotals,
}

/// Lines and bytes cover included files only, from their durable cursor to their frozen horizon.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct ScanCoverage {
    pub included_files: usize,
    pub excluded_files: usize,
    pub appended_files: usize,
    pub complete_lines: u128,
    pub flagged_lines: u128,
    pub complete_bytes: u128,
    pub tail_bytes: u128,
}

impl ScannedSource {
    pub fn coverage(&self) -> ScanCoverage {
        let mut coverage = ScanCoverage::default();
        for file in &self.files {
            let Some(p) = file.progress else {
                coverage.excluded_files += 1;
                continue;
            };
            coverage.included_files += 1;
            coverage.appended_files += usize::from(file.appended);
            coverage.complete_lines += u128::from(p.complete_lines);
            coverage.flagged_lines += u128::from(p.flagged_lines);
            coverage.complete_bytes += u128::from(p.through - p.start);
            coverage.tail_bytes += u128::from(p.remaining_bytes());
        }
        coverage
    }

    /// Only describes reading this selection, not how many measurements can be resolved.
    pub fn status(&self) -> Status {
        if self.files.is_empty() {
            Status::NotSelected
        } else if self.files.iter().all(|file| file.progress.is_none()) {
            Status::Failed
        } else if self.files.iter().all(|file| {
            file.outcome == Outcome::ReadThrough
                && file.progress.is_some_and(|p| p.flagged_lines == 0)
        }) {
            Status::ReadThrough
        } else {
            Status::Incomplete
        }
    }

    pub fn needs_review(&self) -> bool {
        matches!(self.status(), Status::Failed | Status::Incomplete)
            || self.pending.is_some_and(|n| n > 0)
            || self
                .files
                .iter()
                .any(|file| file.prior_isolated.is_some_and(|n| n > 0))
    }

    pub fn effects(&self) -> Effects {
        self.files
            .iter()
            .fold(Effects::default(), |mut total, file| {
                total += file.effects;
                total
            })
    }
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct MultiScanReport {
    pub kimi: ScannedSource,
    pub codex: ScannedSource,
    pub claude: ScannedSource,
    pub antigravity_app: ScannedSource,
    pub antigravity_ide: ScannedSource,
}

impl MultiScanReport {
    fn source_mut(&mut self, source: Source) -> &mut ScannedSource {
        match source {
            Source::Kimi => &mut self.kimi,
            Source::Codex => &mut self.codex,
            Source::Claude => &mut self.claude,
            Source::AntigravityApp => &mut self.antigravity_app,
            Source::AntigravityIde => &mut self.antigravity_ide,
        }
    }
}

fn local_failure(error: Failure) -> bool {
    matches!(
        error,
        Failure::RecordRejected { .. }
            | Failure::NotFound
            | Failure::PermissionDenied
            | Failure::InvalidSelection
            | Failure::DuplicateStream
            | Failure::Unsupported
            | Failure::ReadFailed
            | Failure::InvalidData
            | Failure::FileChanged
            | Failure::BatchRejected
    )
}

/// Read-only, in selection order against one snapshot. The callback receives the original
/// index and tentative progress. Rejected files contribute no changes, including earlier batches.
/// Cancellation, capacity errors, stale ledger or failed final prefix verification invalidate
/// the whole report. No batch can be confirmed. Only source totals describe net changes.
pub fn scan_files(
    ledger: &Ledger,
    selections: Vec<SelectedFile<'_>>,
    mut progress: impl FnMut(usize, ScanProgress) -> ControlFlow<()>,
) -> Result<MultiScanReport, Failure> {
    let failed = |error| reason(SyncError::Ledger(error));
    let (copy, epoch) = ledger.preview_copy().map_err(failed)?;
    copy.limit_scan_storage().map_err(failed)?;
    let mut result = MultiScanReport::default();
    let mut seals = Vec::new();
    let mut physical_files = std::collections::BTreeSet::new();
    let duplicates = crate::sync::duplicate_streams(&selections);
    for (index, selection) in selections.into_iter().enumerate() {
        let source = selection.source();
        let stream = selection.stream;
        let mut stage = Stage::scan();
        let files = &mut result.source_mut(source).files;
        let attempt = if duplicates.contains(&(source, stream)) {
            Err(Failure::DuplicateStream)
        } else {
            selection.rehearse(&copy, &mut stage, |batch| {
                progress(index, ScanProgress::from_batch(batch))
            })
        };
        let report = match attempt {
            Ok(report) => report,
            Err(Failure::LedgerFull) => return Err(Failure::PreviewLimit),
            Err(error) if local_failure(error) => {
                files.push(ScannedFile {
                    index,
                    progress: None,
                    prior_isolated: None,
                    outcome: Outcome::Failed(error),
                    appended: false,
                    effects: Effects::default(),
                });
                continue;
            }
            Err(error) => return Err(error),
        };
        // The scan and the strict confirmation plan must agree about aliases.
        // Both streams have already entered the disposable projection. Discard
        // it as a whole rather than publishing totals from either binding.
        if !physical_files.insert(stage.physical_file().ok_or(Failure::InvalidSelection)?) {
            return Err(Failure::DuplicateStream);
        }
        let progress = ScanProgress::from_batch(&report);
        // Read from the original ledger, not the projection containing this round's gaps.
        // The same final epoch check protects these counts and the net changes.
        let prior_isolated = match (source, progress.start) {
            (_, 0) => 0,
            (Source::Kimi, _) => ledger.kimi_prior_isolations(stream).map_err(failed)?,
            (Source::Codex, _) => ledger.codex_gap_count(stream).map_err(failed)? as u64,
            (Source::AntigravityApp | Source::AntigravityIde, _) => 0,
            (Source::Claude, _) => unreachable!("unsupported preview source"),
        };
        seals.push((source, files.len(), stage));
        files.push(ScannedFile {
            index,
            progress: Some(progress),
            prior_isolated: Some(prior_isolated),
            outcome: report.outcome,
            appended: false,
            effects: report.effects,
        });
    }
    for source in Source::ALL {
        let summary = result.source_mut(source);
        if summary.files.iter().all(|file| file.progress.is_none()) {
            continue;
        }
        summary.pending = Some(copy.preview_pending(source).map_err(failed)?);
        ledger
            .visit_preview_changes(&copy, &epoch, source.name(), |change| {
                match (change.before, change.after) {
                    (None, Some(row)) => summary.added.include(&row),
                    (Some(_), Some(row)) => summary.corrected.include(&row),
                    (Some(row), None) => summary.removed.include(&row),
                    (None, None) => unreachable!("only changed rows are visited"),
                }
            })
            .map_err(failed)?;
    }
    for (source, position, stage) in seals {
        let file = &mut result.source_mut(source).files[position];
        file.appended = stage.has_appends().map_err(reason)?;
        if file.appended && file.outcome == Outcome::ReadThrough {
            file.outcome = Outcome::Appended;
        }
    }
    ledger.check_preview_epoch(&epoch).map_err(failed)?;
    Ok(result)
}
