use crate::{
    kimi::{SyncError, wire_file::Stage},
    ledger::{Ledger, Row},
    sync::{Failure, FileReport, Outcome, SelectedFile, Source, SourceReport, reason},
};

/// A net change by stable key, including rows without a trusted event time.
/// Contains ledger metadata; do not expose this type to the WebView or logs.
pub struct Change {
    pub before: Option<Row>,
    pub after: Option<Row>,
}

pub struct FilePreview<'a> {
    ledger: &'a Ledger,
    source: Source,
    stream: String,
    stage: Stage,
    epoch: crate::ledger::PreviewEpoch,
    report: FileReport,
    changes: Vec<Change>,
}

impl FilePreview<'_> {
    /// Consumes this plan. Only frozen facts from the verified prefix can be applied;
    /// new bytes require a fresh preview, even if they completed a partial line.
    pub fn confirm(mut self) -> Result<SourceReport, Failure> {
        let appended = self.ledger.confirm_file(
            self.epoch,
            &self.stream,
            self.stage,
            &self.report,
            &self.changes,
        )?;
        if appended && self.report.outcome == Outcome::ReadThrough {
            self.report.outcome = Outcome::Appended;
        }
        Ok(SourceReport::completed_file(
            self.ledger,
            self.source,
            self.report,
        ))
    }

    pub fn report(&self) -> &FileReport {
        &self.report
    }
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
}

/// Strict single-file rehearsal, not the diagnostic sample summary. Any rejection
/// discards the entire rehearsal. No state or successful sync time is published.
/// Limited to a 32 MiB ledger, a 1 MiB file horizon and 1,024 new complete lines.
pub fn file<'a>(
    ledger: &'a Ledger,
    selection: SelectedFile<'_>,
) -> Result<FilePreview<'a>, Failure> {
    let source = selection.source();
    let stream = selection.stream.to_owned();
    let (copy, epoch) = ledger
        .preview_copy()
        .map_err(|error| reason(SyncError::Ledger(error)))?;
    let mut stage = Stage::default();
    let mut report =
        selection.rehearse(&copy, &mut stage, |_| std::ops::ControlFlow::Continue(()))?;
    if stage.has_appends().map_err(reason)? && report.outcome == Outcome::ReadThrough {
        report.outcome = Outcome::Appended;
    }
    let changes = ledger
        .preview_changes(&copy, &epoch, source.name())
        .map_err(|error| reason(SyncError::Ledger(error)))?;
    Ok(FilePreview {
        ledger,
        source,
        stream,
        stage,
        epoch,
        report,
        changes,
    })
}
