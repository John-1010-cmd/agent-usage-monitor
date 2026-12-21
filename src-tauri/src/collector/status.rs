use crate::{
    discovery::{Area, Directory, Discovery},
    ledger::Ledger,
    monitor::{Phase, Problem, SourceProgress, Tool},
    sync::{Failure, Outcome, Source, SourceReport, Status},
};

pub(crate) fn problem(failure: Failure) -> Problem {
    match failure {
        Failure::NotFound => Problem::NotFound,
        Failure::PermissionDenied => Problem::PermissionDenied,
        Failure::FileChanged
        | Failure::Conflict
        | Failure::DuplicateStream
        | Failure::PreviewExpired => Problem::Changed,
        Failure::LedgerFailed
        | Failure::LedgerBusy
        | Failure::LedgerFull
        | Failure::LedgerReadOnly => Problem::Storage,
        Failure::ReadFailed | Failure::InvalidClock | Failure::Cancelled => Problem::ReadFailed,
        Failure::InvalidData
        | Failure::Unsupported
        | Failure::InvalidSelection
        | Failure::RecordRejected { .. }
        | Failure::BatchRejected
        | Failure::PreviewLimit => Problem::Unsupported,
    }
}

fn issue(dir: &Directory) -> Option<Problem> {
    match dir {
        Directory::Read { issues, .. } => issues.first().copied().map(problem),
        Directory::Unavailable(e) => Some(problem(*e)),
        Directory::NotSelected => None,
    }
}

pub(crate) struct Scan {
    pub states: [SourceProgress; 2],
    lines: [u128; 2],
    gaps: [u128; 2],
}

impl Scan {
    pub fn begin(ledger: &Ledger, found: &Discovery) -> Self {
        let mut kimi = SourceProgress::idle(Tool::Kimi);
        let mut codex = SourceProgress::idle(Tool::Codex);
        kimi.problem = issue(&found.kimi);
        codex.problem = issue(&found.sessions).or_else(|| match &found.archived_sessions {
            Directory::Unavailable(Failure::NotFound) => None,
            archive => issue(archive),
        });
        let mut states = [kimi, codex];
        for (state, source) in states.iter_mut().zip([Source::Kimi, Source::Codex]) {
            state.phase = Phase::Scanning;
            match ledger.last_sync_success_ms(source) {
                Ok(time) => state.last_success_ms = time,
                Err(_) => state.problem = Some(Problem::Storage),
            }
        }
        let mut gaps = [0u128; 2];
        for candidate in found.files() {
            let stream = candidate.stream();
            let (i, result) = match candidate.area() {
                Area::AntigravityApp | Area::AntigravityIde => continue,
                Area::Kimi => (
                    0,
                    ledger.cursor("kimi", stream).and_then(|at| {
                        if at == 0 {
                            Ok(0)
                        } else {
                            ledger.kimi_prior_isolations(stream)
                        }
                    }),
                ),
                Area::Sessions | Area::Archive => {
                    (1, ledger.codex_gap_count(stream).map(|n| n as u64))
                }
            };
            states[i].files += 1;
            match result {
                Ok(n) => gaps[i] += u128::from(n),
                Err(_) => states[i].problem = Some(Problem::Storage),
            }
        }
        for (state, count) in states.iter_mut().zip(gaps) {
            if count > 0 {
                state.gaps = count.to_string();
                state.problem.get_or_insert(Problem::Gap);
            }
        }
        Self {
            states,
            lines: [0; 2],
            gaps,
        }
    }

    pub fn committed(&mut self, source: Source, lines: u64, gaps: u64, finished: bool) {
        let i = usize::from(source == Source::Codex);
        self.lines[i] += u128::from(lines);
        self.gaps[i] += u128::from(gaps);
        let state = &mut self.states[i];
        state.lines = self.lines[i].to_string();
        state.finished += u32::from(finished);
        if gaps != 0 {
            state.gaps = self.gaps[i].to_string();
            state.problem.get_or_insert(Problem::Gap);
        }
    }

    pub fn finish(
        mut self,
        found: &Discovery,
        kimi: &SourceReport,
        codex: &SourceReport,
        cancelled: bool,
    ) -> Vec<SourceProgress> {
        for (state, (source, report)) in self
            .states
            .iter_mut()
            .zip([(Source::Kimi, kimi), (Source::Codex, codex)])
        {
            finish_source(state, found, source, report, cancelled);
        }
        self.states.into()
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn desktop(
    found: &Discovery,
    source: Source,
    report: &SourceReport,
    cancelled: bool,
) -> SourceProgress {
    let (tool, directory) = match source {
        Source::AntigravityApp => (Tool::AntigravityApp, &found.antigravity_app),
        Source::AntigravityIde => (Tool::AntigravityIde, &found.antigravity_ide),
        _ => unreachable!("only desktop transcript sources"),
    };
    let mut state = SourceProgress::idle(tool);
    state.problem = issue(directory);
    state.files = report.files.len() as u32;
    state.finished = report
        .files
        .iter()
        .filter(|f| f.outcome == Outcome::ReadThrough)
        .count() as u32;
    state.lines = report.confirmed_lines().to_string();
    finish_source(&mut state, found, source, report, cancelled);
    state
}

fn finish_source(
    state: &mut SourceProgress,
    found: &Discovery,
    source: Source,
    report: &SourceReport,
    cancelled: bool,
) {
    state.last_success_ms = report.last_success_ms;
    for file in &report.files {
        match file.outcome {
            Outcome::Failed(Failure::Cancelled) | Outcome::ReadThrough => (),
            Outcome::Failed(failure) => state.problem = Some(problem(failure)),
            Outcome::AwaitingLine => {
                state.problem.get_or_insert(Problem::PartialLine);
            }
            Outcome::Appended => {
                state.problem.get_or_insert(Problem::Changed);
            }
        }
    }
    if let Some(failure) = report.completion_failure {
        state.problem = Some(problem(failure));
    }
    state.phase = if cancelled {
        Phase::Cancelled
    } else if found.status(source) == Status::Failed || report.status() == Status::Failed {
        Phase::Failed
    } else if state.problem.is_some() {
        Phase::Partial
    } else {
        Phase::Following
    };
}
