use super::ScanProgress;
use crate::{
    kimi::{SyncError, wire_file::Stage},
    ledger::{Ledger, Row},
    sync::{Failure, FileReport, Outcome, SelectedFile, Source, SourceReport, reason},
};
use std::{
    ops::ControlFlow,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime},
};

const MAX_CONFIRMATION_AGE: Duration = Duration::from_secs(5 * 60);
pub(crate) const MAX_IMPORT_FILES: usize = 64;
pub(crate) const MAX_IMPORT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_IMPORT_LINES: usize = 32_768;
const MAX_IMPORT_CHANGES: usize = 32_768;
const MAX_COVERAGE_MEMBERS: usize = 32_768;

struct ImportBudget {
    bytes: u64,
    lines: usize,
    members: usize,
}

impl ImportBudget {
    fn consume(&mut self, report: &FileReport) -> Result<(), Failure> {
        // Include old prefixes and unfinished tails. Both must be re-hashed.
        let bytes = report.horizon.ok_or(Failure::InvalidSelection)?;
        let lines = usize::try_from(report.confirmed_lines).map_err(|_| Failure::PreviewLimit)?;
        self.bytes = self.bytes.checked_sub(bytes).ok_or(Failure::PreviewLimit)?;
        self.lines = self.lines.checked_sub(lines).ok_or(Failure::PreviewLimit)?;
        Ok(())
    }
}

/// A net change by stable key, including rows without a trusted event time.
/// Contains ledger metadata; do not expose this type to the WebView or logs.
pub struct Change {
    pub before: Option<Row>,
    pub after: Option<Row>,
}

pub(crate) struct PreparedFile {
    source: Source,
    pub stream: String,
    pub stage: Stage,
    pub report: FileReport,
}

impl PreparedFile {
    pub fn recheck_path(&mut self) -> Result<(), Failure> {
        if self.stage.recheck_path().map_err(reason)? && self.report.outcome == Outcome::ReadThrough
        {
            self.report.outcome = Outcome::Appended;
        }
        Ok(())
    }

    pub fn verify(&mut self) -> Result<(), Failure> {
        if self.stage.has_appends().map_err(reason)? && self.report.outcome == Outcome::ReadThrough
        {
            self.report.outcome = Outcome::Appended;
        }
        Ok(())
    }
}

#[derive(Default, Debug, Eq, PartialEq)]
pub struct ImportTotals {
    pub added: super::ScanTotals,
    pub corrected_before: super::ScanTotals,
    pub corrected_after: super::ScanTotals,
    pub removed: super::ScanTotals,
    pub source_pending: u64,
}

impl ImportTotals {
    pub(super) fn include(&mut self, change: &Change) -> Result<(), crate::ledger::Error> {
        match (&change.before, &change.after) {
            (None, Some(row)) => self.added.include(row),
            (Some(row), None) => self.removed.include(row),
            (Some(before), Some(after)) => {
                self.corrected_before.include(before)?;
                self.corrected_after.include(after)
            }
            (None, None) => Err(crate::ledger::Error::PreviewConflict),
        }
    }
}

pub struct FilesPreview<'a> {
    created: Instant,
    wall_time: SystemTime,
    totals: std::collections::BTreeMap<Source, ImportTotals>,
    ledger: &'a Ledger,
    files: Vec<PreparedFile>,
    epoch: crate::ledger::PreviewEpoch,
    changes: Vec<Change>,
}

impl FilesPreview<'_> {
    /// Move the original staged batches, projection, seals and clocks between
    /// two serialized native commands. Only the borrowed connection is left
    /// behind. The owner must supply that same Store instance on checkout.
    #[cfg(all(debug_assertions, target_os = "macos"))]
    pub(crate) fn into_commit(
        self,
    ) -> impl FnOnce(&Ledger, &AtomicBool, &dyn Fn() -> Result<(), Failure>) -> Result<(), Failure>
    + Send
    + use<> {
        let Self {
            created,
            wall_time,
            mut files,
            epoch,
            changes,
            ..
        } = self;
        move |ledger, cancel, check_scope| {
            let check = || {
                if cancel.load(Ordering::Acquire) {
                    return Err(Failure::Cancelled);
                }
                if created.elapsed() >= MAX_CONFIRMATION_AGE
                    || !wall_time.elapsed().is_ok_and(|d| d < MAX_CONFIRMATION_AGE)
                {
                    return Err(Failure::PreviewExpired);
                }
                check_scope()
            };
            check()?;
            ledger.confirm_files(epoch, &mut files, &changes, check)
        }
    }

    /// One atomic historical import. Unlike a sync, this never advances source freshness.
    pub fn confirm(self) -> Result<Vec<(Source, FileReport)>, Failure> {
        self.confirm_within(MAX_CONFIRMATION_AGE)
    }

    /// A caller can shorten, but never extend, the five-minute lifetime. Count
    /// lock waits, verification and sleep, and fail closed on clock rollback.
    pub fn confirm_within(self, lifetime: Duration) -> Result<Vec<(Source, FileReport)>, Failure> {
        self.commit(lifetime, None)
    }

    /// Cooperatively cancel up to the last check before COMMIT. The flag is
    /// read between batches and verification steps. No caller code runs in
    /// the writer transaction. A late request cannot undo a successful commit.
    pub fn confirm_cancellable(
        self,
        cancelled: &AtomicBool,
    ) -> Result<Vec<(Source, FileReport)>, Failure> {
        self.commit(MAX_CONFIRMATION_AGE, Some(cancelled))
    }

    fn commit(
        self,
        lifetime: Duration,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Vec<(Source, FileReport)>, Failure> {
        Ok(self
            .commit_prepared(lifetime, cancelled)?
            .into_iter()
            .map(|f| (f.source, f.report))
            .collect())
    }

    // The private rebuild rehearsal needs the input seals after the staging
    // transaction. The prepared batches have already been drained at that point.
    #[cfg(unix)]
    pub(crate) fn commit_rehearsal(self) -> Result<Vec<PreparedFile>, Failure> {
        self.commit_prepared(MAX_CONFIRMATION_AGE, None)
    }

    fn commit_prepared(
        mut self,
        lifetime: Duration,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Vec<PreparedFile>, Failure> {
        let limit = lifetime.min(MAX_CONFIRMATION_AGE);
        let check = || {
            if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return Err(Failure::Cancelled);
            }
            if self.created.elapsed() < limit && self.wall_time.elapsed().is_ok_and(|d| d < limit) {
                Ok(())
            } else {
                Err(Failure::PreviewExpired)
            }
        };
        check()?;
        self.ledger
            .confirm_files(self.epoch, &mut self.files, &self.changes, check)?;
        Ok(self.files)
    }

    pub fn totals(&self, source: Source) -> Option<&ImportTotals> {
        self.totals.get(&source)
    }

    pub fn reports(&self) -> impl Iterator<Item = (Source, &FileReport)> {
        self.files.iter().map(|f| (f.source, &f.report))
    }

    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
}

pub struct FilePreview<'a>(FilesPreview<'a>);

impl FilePreview<'_> {
    /// Consumes this plan. Only frozen facts from the verified prefix can be applied;
    /// new bytes require a fresh preview, even if they completed a partial line.
    pub fn confirm(self) -> Result<SourceReport, Failure> {
        let db = self.0.ledger;
        let (source, file) = self.0.confirm()?.pop().ok_or(Failure::InvalidSelection)?;
        Ok(SourceReport::completed_file(db, source, file))
    }

    pub fn report(&self) -> &FileReport {
        &self.0.files[0].report
    }
    pub fn changes(&self) -> &[Change] {
        self.0.changes()
    }
}

/// Strict single-file rehearsal with the same completion semantics as a single-file sync.
pub fn file<'a>(
    ledger: &'a Ledger,
    selection: SelectedFile<'_>,
) -> Result<FilePreview<'a>, Failure> {
    files(ledger, vec![selection]).map(FilePreview)
}

/// All selected inputs share one projected ledger. A rejected or repeated physical file
/// invalidates the plan, even when selected with another stream or path alias.
/// Up to eight files of 1 MiB / 1,024 new complete lines each and a 32 MiB source ledger.
pub fn files<'a>(
    ledger: &'a Ledger,
    selections: Vec<SelectedFile<'_>>,
) -> Result<FilesPreview<'a>, Failure> {
    prepare(ledger, selections, None, |_, _| ControlFlow::Continue(()))
}

/// Opt-in, all-or-nothing plan for a trusted Rust caller. At most 64 selected
/// files, 64 MiB of frozen prefixes in total, 32,768 new complete lines and
/// 32,768 net changes. The source ledger must fit in 64 MiB. No files are
/// discovered automatically. Progress is tentative and uses selection indices.
/// Breaking after a batch drops the projection and every prepared fact.
pub fn plan_import<'a>(
    ledger: &'a Ledger,
    selections: Vec<SelectedFile<'_>>,
    progress: impl FnMut(usize, ScanProgress) -> ControlFlow<()>,
) -> Result<FilesPreview<'a>, Failure> {
    prepare(
        ledger,
        selections,
        Some(ImportBudget {
            bytes: MAX_IMPORT_BYTES,
            lines: MAX_IMPORT_LINES,
            members: MAX_COVERAGE_MEMBERS,
        }),
        progress,
    )
}

fn prepare<'a>(
    ledger: &'a Ledger,
    selections: Vec<SelectedFile<'_>>,
    mut budget: Option<ImportBudget>,
    mut progress: impl FnMut(usize, ScanProgress) -> ControlFlow<()>,
) -> Result<FilesPreview<'a>, Failure> {
    if selections.is_empty() {
        return Err(Failure::InvalidSelection);
    }
    let file_limit = if budget.is_some() {
        MAX_IMPORT_FILES
    } else {
        8
    };
    if selections.len() > file_limit {
        return Err(Failure::PreviewLimit);
    }
    if !crate::sync::duplicate_streams(&selections).is_empty() {
        return Err(Failure::DuplicateStream);
    }
    let failed = |error| reason(SyncError::Ledger(error));
    let (copy, epoch) = if budget.is_some() {
        ledger.import_copy().map_err(failed)?
    } else {
        let (copy, epoch) = ledger.preview_copy().map_err(failed)?;
        copy.limit_scan_storage().map_err(failed)?;
        (copy, epoch)
    };
    let mut files = Vec::with_capacity(selections.len());
    let mut sources = std::collections::BTreeSet::new();
    let mut physical_files = std::collections::BTreeSet::new();
    for (index, selection) in selections.into_iter().enumerate() {
        let source = selection.source();
        let stream = selection.stream.to_owned();
        let mut stage = match &budget {
            Some(remaining) => Stage::import(remaining.bytes, remaining.lines, remaining.members),
            None => Stage::default(),
        };
        let mut report = selection
            .rehearse(&copy, &mut stage, |batch| {
                progress(index, ScanProgress::from_batch(batch))
            })
            .map_err(|e| {
                if e == Failure::LedgerFull {
                    Failure::PreviewLimit
                } else {
                    e
                }
            })?;
        if !physical_files.insert(stage.physical_file().ok_or(Failure::InvalidSelection)?) {
            return Err(Failure::DuplicateStream);
        }
        if let Some(remaining) = &mut budget {
            remaining.consume(&report)?;
            remaining.members = stage.remaining_members().ok_or(Failure::InvalidSelection)?;
        }
        report.index = index;
        sources.insert(source);
        files.push(PreparedFile {
            source,
            stream,
            stage,
            report,
        });
    }
    let mut changes = vec![];
    let mut totals = std::collections::BTreeMap::new();
    for source in sources {
        let mut total = ImportTotals {
            source_pending: copy.preview_pending(source).map_err(failed)?,
            ..ImportTotals::default()
        };
        ledger
            .visit_preview_changes(&copy, &epoch, source.name(), |change| {
                if budget.is_some() && changes.len() >= MAX_IMPORT_CHANGES {
                    return Err(crate::ledger::Error::PreviewLimit);
                }
                total.include(&change)?;
                changes.push(change);
                Ok(())
            })
            .map_err(failed)?;
        totals.insert(source, total);
    }
    for file in &mut files {
        file.verify()?;
    }
    for file in &mut files {
        file.recheck_path()?;
    }
    ledger.check_preview_epoch(&epoch).map_err(failed)?;
    Ok(FilesPreview {
        created: Instant::now(),
        wall_time: SystemTime::now(),
        ledger,
        epoch,
        files,
        changes,
        totals,
    })
}
