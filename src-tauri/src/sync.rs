//! One local sync of explicitly selected files; this module never discovers paths or opens a ledger.
use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    claude, codex,
    kimi::{
        self, SyncError,
        wire_file::{Receipt, Window},
    },
    ledger::{self, Effects, Ledger},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Kimi,
    Codex,
    Claude,
}
impl Source {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Kimi => "kimi",
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }
}

type ReadFile<'a> = dyn FnMut(&Ledger, Window<'_>) -> Result<Receipt, SyncError> + 'a;

/// A trusted Rust caller supplies an approved root, a relative file, its generation key,
/// and evidence for already completed records. No caller-supplied file reader is accepted.
pub struct SelectedFile<'a> {
    source: Source,
    pub(crate) stream: &'a str,
    read: Box<ReadFile<'a>>,
}
impl<'a> SelectedFile<'a> {
    pub(crate) fn source(&self) -> Source {
        self.source
    }

    pub(crate) fn discovered(mut self, horizon: u64) -> Self {
        let mut read = self.read;
        let stream = self.stream;
        self.read = Box::new(move |db, window| {
            read(
                db,
                Window {
                    horizon: Some(horizon),
                    discovered_stream: Some(stream),
                    ..window
                },
            )
        });
        self
    }

    pub(crate) fn unsupported(source: Source, stream: &'a str) -> Self {
        Self {
            source,
            stream,
            read: Box::new(|_, _| Err(SyncError::Input(io::ErrorKind::Unsupported.into()))),
        }
    }

    pub(crate) fn rehearse(
        mut self,
        copy: &Ledger,
        stage: &mut kimi::wire_file::Stage,
        mut progress: impl FnMut(&FileReport) -> std::ops::ControlFlow<()>,
    ) -> Result<FileReport, Failure> {
        if !kimi::valid_identifier(self.stream) {
            return Err(Failure::InvalidSelection);
        }
        if self.source == Source::Claude {
            return Err(Failure::Unsupported);
        }
        copy.project_file(|projection| {
            let mut file = FileReport::new(0);
            loop {
                let window = Window {
                    stage: Some(stage),
                    projection: Some(projection),
                    ..Window::default()
                };
                let more = file.advance(copy, &mut self, window).map_err(reason)?;
                if progress(&file).is_break() {
                    return Err(Failure::Cancelled);
                }
                if !more {
                    return Ok(file);
                }
            }
        })
    }

    pub fn kimi(
        input: kimi::WireInput<'a>,
        mut bind: impl FnMut(u64, kimi::Kind) -> Option<kimi::Binding> + 'a,
    ) -> Self {
        Self {
            source: Source::Kimi,
            stream: input.stream,
            read: Box::new(move |db, w| kimi::sync_batch(db, input, w, &mut bind)),
        }
    }
    /// Opt in only for a profile and per-line identity evidence supplied by a trusted caller.
    pub fn kimi_nested(
        input: kimi::WireInput<'a>,
        profile: kimi::nested::Profile<'a>,
        mut evidence: impl FnMut(u64) -> Option<kimi::nested::Evidence> + 'a,
    ) -> Self {
        Self {
            source: Source::Kimi,
            stream: input.stream,
            read: Box::new(move |db, w| {
                kimi::nested::sync_batch(db, input, w, profile, &mut evidence)
            }),
        }
    }
    pub fn codex(
        input: codex::Input<'a>,
        mut bind: impl FnMut(u64) -> Option<codex::Binding> + 'a,
    ) -> Self {
        Self {
            source: Source::Codex,
            stream: input.stream,
            read: Box::new(move |db, w| codex::sync_batch(db, input, w, &mut bind)),
        }
    }
    pub fn claude(
        input: claude::Input<'a>,
        mut bind: impl FnMut(u64) -> Option<claude::Evidence> + 'a,
    ) -> Self {
        Self {
            source: Source::Claude,
            stream: input.stream,
            read: Box::new(move |db, w| claude::sync_batch(db, input, w, &mut bind)),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    NotFound,
    PermissionDenied,
    InvalidSelection,
    DuplicateStream,
    PreviewLimit,
    Cancelled,
    FileChanged,
    InvalidData,
    RecordRejected { offset: u64 },
    ReadFailed,
    Unsupported,
    LedgerFailed,
    LedgerReadOnly,
    LedgerBusy,
    LedgerFull,
    InvalidClock,
    BatchRejected,
    Conflict,
}

pub(crate) fn reason(err: SyncError) -> Failure {
    if let Some(offset) = err.rejected_offset() {
        return Failure::RecordRejected { offset };
    }
    match err {
        SyncError::Input(err) if kimi::wire_file::is_changed(&err) => Failure::FileChanged,
        #[cfg(unix)]
        SyncError::Input(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            Failure::InvalidSelection
        }
        SyncError::Input(err) => match err.kind() {
            io::ErrorKind::NotFound => Failure::NotFound,
            io::ErrorKind::PermissionDenied => Failure::PermissionDenied,
            io::ErrorKind::InvalidInput | io::ErrorKind::NotADirectory => Failure::InvalidSelection,
            io::ErrorKind::FileTooLarge => Failure::PreviewLimit,
            io::ErrorKind::InvalidData => Failure::InvalidData,
            io::ErrorKind::Unsupported => Failure::Unsupported,
            _ => Failure::ReadFailed,
        },
        SyncError::Ledger(err) => {
            use ledger::Error::*;
            use rusqlite::ErrorCode;
            match err {
                Sqlite(e) => match e.sqlite_error_code() {
                    Some(ErrorCode::ReadOnly) => Failure::LedgerReadOnly,
                    Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
                        Failure::LedgerBusy
                    }
                    Some(ErrorCode::DiskFull) => Failure::LedgerFull,
                    _ => Failure::LedgerFailed,
                },
                PreviewLimit => Failure::PreviewLimit,
                PreviewConflict
                | CursorConflict { .. }
                | SourceRevisionConflict { .. }
                | KimiCheckpointConflict
                | ClaudeCheckpointConflict => Failure::Conflict,
                InvalidEvent { .. }
                | RevisionConflict { .. }
                | ClaudeEvidenceConflict(_)
                | CodexConflict(_)
                | InvalidClaudeBatch
                | InvalidKimiBatch => Failure::BatchRejected,
                _ => Failure::LedgerFailed,
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    ReadThrough,
    AwaitingLine,
    /// More bytes were present beyond the reviewed prefix at final verification.
    Appended,
    Failed(Failure),
}
/// Read status for this selection and pass only, never a verdict about all historical usage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    NotSelected,
    ReadThrough,
    Incomplete,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileReport {
    /// Position in the caller's selection, not a filename or a source identifier.
    pub index: usize,
    /// Last acknowledged cursor known to this run. None means no trustworthy position.
    pub through: Option<u64>,
    /// File size at its first batch, when known. Appends beyond it belong to the next pass.
    pub horizon: Option<u64>,
    pub confirmed_bytes: u64,
    pub confirmed_lines: u64,
    /// Only changes from this file's successfully committed batches.
    pub effects: Effects,
    /// Confirmed lines quarantined (Kimi) or recorded as gaps (Codex) in this invocation.
    pub flagged_lines: u64,
    pub outcome: Outcome,
}
#[derive(Debug, Default, Eq, PartialEq)]
pub struct SourceReport {
    pub files: Vec<FileReport>,
    /// Last persisted fully read selection (UTC epoch milliseconds); None is not time zero.
    pub last_success_ms: Option<i64>,
    /// A status read/write or clock failure is not a rollback of committed input batches.
    pub completion_failure: Option<Failure>,
}
impl SourceReport {
    pub fn effects(&self) -> Effects {
        self.files
            .iter()
            .fold(Effects::default(), |mut total, file| {
                total += file.effects;
                total
            })
    }

    pub fn confirmed_lines(&self) -> u128 {
        self.files
            .iter()
            .map(|f| u128::from(f.confirmed_lines))
            .sum()
    }
    pub fn confirmed_bytes(&self) -> u128 {
        self.files
            .iter()
            .map(|f| u128::from(f.confirmed_bytes))
            .sum()
    }
    pub fn status(&self) -> Status {
        if self.files.is_empty() {
            Status::NotSelected
        } else if self
            .files
            .iter()
            .all(|f| f.outcome == Outcome::ReadThrough && f.flagged_lines == 0)
            && self.completion_failure.is_none()
        {
            Status::ReadThrough
        } else if self
            .files
            .iter()
            .all(|f| matches!(f.outcome, Outcome::Failed(_)) && f.confirmed_lines == 0)
        {
            Status::Failed
        } else {
            Status::Incomplete
        }
    }
}
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Report {
    pub kimi: SourceReport,
    pub codex: SourceReport,
    pub claude: SourceReport,
}
impl Report {
    fn source(&mut self, source: Source) -> &mut SourceReport {
        match source {
            Source::Kimi => &mut self.kimi,
            Source::Codex => &mut self.codex,
            Source::Claude => &mut self.claude,
        }
    }
}

impl FileReport {
    fn new(index: usize) -> Self {
        Self {
            index,
            through: None,
            horizon: None,
            confirmed_bytes: 0,
            confirmed_lines: 0,
            effects: Effects::default(),
            flagged_lines: 0,
            outcome: Outcome::ReadThrough,
        }
    }

    fn advance(
        &mut self,
        db: &Ledger,
        file: &mut SelectedFile<'_>,
        mut window: Window<'_>,
    ) -> Result<bool, SyncError> {
        let cursor = match self.through {
            Some(cursor) => cursor,
            None => db
                .cursor(file.source.name(), file.stream)
                .map_err(SyncError::Ledger)?,
        };
        self.through = Some(cursor);
        window.expected_cursor = Some(cursor);
        window.horizon = self.horizon;
        let receipt = (file.read)(db, window)?;
        let p = receipt.progress;
        self.horizon = Some(receipt.horizon);
        self.through = Some(p.through);
        self.confirmed_bytes += p.through - p.from;
        self.confirmed_lines += p.complete_lines as u64;
        self.flagged_lines += receipt.flagged_lines;
        self.effects += receipt.effects;
        if p.partial_tail {
            self.outcome = Outcome::AwaitingLine;
        }
        Ok(!p.partial_tail && p.through < receipt.horizon)
    }
}

pub(crate) fn duplicate_streams<'a>(
    files: &[SelectedFile<'a>],
) -> std::collections::BTreeSet<(Source, &'a str)> {
    let mut seen = std::collections::BTreeSet::new();
    files
        .iter()
        .map(|file| (file.source, file.stream))
        .filter(|key| !seen.insert(*key))
        .collect()
}

/// Drain complete lines up to each selected file's first observed size, one batch per turn.
/// Counters cover this invocation's acknowledged input, not events or coverage of a client.
/// Failures stop only the affected file. Reuse the selection to resume from durable cursors.
/// Duplicate (source, stream) entries are all rejected before I/O. File indices retain input order.
#[must_use]
pub fn sync_once(ledger: &Ledger, files: &mut [SelectedFile<'_>]) -> Report {
    sync_once_with_clock(ledger, files, SystemTime::now)
}

/// As `sync_once`, sampling the completion clock after file processing, not during decoding.
#[must_use]
pub fn sync_once_with_clock(
    ledger: &Ledger,
    files: &mut [SelectedFile<'_>],
    clock: impl FnOnce() -> SystemTime,
) -> Report {
    run_once(ledger, files, clock, &mut [])
}

pub(crate) fn run_once(
    ledger: &Ledger,
    files: &mut [SelectedFile<'_>],
    clock: impl FnOnce() -> SystemTime,
    observations: &mut [crate::recent::Observation],
) -> Report {
    let mut entries: Vec<_> = (0..files.len()).map(FileReport::new).collect();
    let duplicates = duplicate_streams(files);
    let mut queue = std::collections::VecDeque::new();
    for (i, file) in files.iter().enumerate() {
        if duplicates.contains(&(file.source, file.stream)) {
            entries[i].outcome = Outcome::Failed(Failure::DuplicateStream);
        } else if !kimi::valid_identifier(file.stream) {
            entries[i].outcome = Outcome::Failed(Failure::InvalidSelection);
        } else {
            queue.push_back(i);
        }
    }
    while let Some(i) = queue.pop_front() {
        let window = Window {
            recent: observations
                .get_mut(i)
                .filter(|_| files[i].source == Source::Kimi),
            ..Window::default()
        };
        match entries[i].advance(ledger, &mut files[i], window) {
            Ok(true) => queue.push_back(i),
            Ok(false) => (),
            Err(err) => entries[i].outcome = Outcome::Failed(reason(err)),
        }
    }
    let mut report = Report::default();
    for (file, entry) in files.iter().zip(entries) {
        report.source(file.source).files.push(entry);
    }
    let sample_clock = !observations.is_empty()
        || [&report.kimi, &report.codex, &report.claude]
            .iter()
            .any(|r| r.status() == Status::ReadThrough);
    let completed_at = sample_clock.then(|| milliseconds(clock()));
    for source in [Source::Kimi, Source::Codex, Source::Claude] {
        report.source(source).finish(ledger, source, completed_at);
    }
    report
}

pub(crate) fn milliseconds(time: SystemTime) -> Result<i64, Failure> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|t| i64::try_from(t.as_millis()).ok())
        .ok_or(Failure::InvalidClock)
}

impl SourceReport {
    pub(crate) fn completed_file(db: &Ledger, source: Source, report: FileReport) -> Self {
        let mut result = Self {
            files: vec![report],
            ..Self::default()
        };
        let completed_at =
            (result.status() == Status::ReadThrough).then(|| milliseconds(SystemTime::now()));
        result.finish(db, source, completed_at);
        result
    }

    fn finish(&mut self, db: &Ledger, source: Source, completed_at: Option<Result<i64, Failure>>) {
        if let Some(at) = completed_at.filter(|_| self.status() == Status::ReadThrough) {
            match at.and_then(|ms| {
                db.record_sync_success(source, ms)
                    .map_err(|e| reason(SyncError::Ledger(e)))
            }) {
                Ok(ms) => {
                    self.last_success_ms = Some(ms);
                    return;
                }
                Err(failure) => self.completion_failure = Some(failure),
            }
        }
        match db.last_sync_success_ms(source) {
            Ok(last) => self.last_success_ms = last,
            Err(e) => {
                self.completion_failure
                    .get_or_insert_with(|| reason(SyncError::Ledger(e)));
            }
        }
    }
}
