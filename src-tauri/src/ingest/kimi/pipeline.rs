use std::{error::Error, fmt, io};

use super::{Binding, Fact, Kind, Progress, WireInput, decode, wire_file};
use crate::ledger::{self, Ledger};

#[derive(Debug)]
pub enum SyncError {
    Input(io::Error),
    Ledger(ledger::Error),
}

#[derive(Debug)]
struct RejectedLine {
    offset: u64,
    cause: io::Error,
}
impl fmt::Display for RejectedLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.cause.fmt(f)
    }
}
impl Error for RejectedLine {}

impl SyncError {
    pub(crate) fn at_line(self, offset: u64) -> Self {
        match self {
            Self::Input(cause) => {
                Self::Input(io::Error::new(cause.kind(), RejectedLine { offset, cause }))
            }
            other => other,
        }
    }
    pub(crate) fn rejected_offset(&self) -> Option<u64> {
        let Self::Input(cause) = self else {
            return None;
        };
        Some(cause.get_ref()?.downcast_ref::<RejectedLine>()?.offset)
    }
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(e) => write!(f, "wire input: {e}"),
            Self::Ledger(e) => e.fmt(f),
        }
    }
}

impl Error for SyncError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Input(e) => Some(e),
            Self::Ledger(e) => Some(e),
        }
    }
}

/// Reads at most one bounded batch. The callback can attest the identity/scope of
/// the specific completed line at `offset`, never of unseen lines. It supplies no usage.
/// A top-level or nested loop usage envelope without a supported mapping rejects the batch.
pub fn sync_file(
    ledger: &Ledger,
    input: WireInput<'_>,
    binding: impl FnMut(u64, Kind) -> Option<Binding>,
) -> Result<Progress, SyncError> {
    sync_batch(ledger, input, wire_file::Window::default(), binding).map(|r| r.progress)
}

pub(crate) fn sync_batch(
    ledger: &Ledger,
    input: WireInput<'_>,
    window: wire_file::Window<'_>,
    mut binding: impl FnMut(u64, Kind) -> Option<Binding>,
) -> Result<wire_file::Receipt, SyncError> {
    read_and_commit(ledger, input, window, |offset, bytes| {
        decode::decode(offset, bytes, &mut binding)
    })
}

impl WireInput<'_> {
    pub(crate) fn sync_alpha(
        self,
        ledger: &Ledger,
        window: wire_file::Window<'_>,
        mut bind: impl FnMut(&[u8]) -> Option<Binding>,
    ) -> Result<wire_file::Receipt, SyncError> {
        read_and_commit(ledger, self, window, |offset, bytes| {
            let mut proof = bind(bytes);
            decode::decode(offset, bytes, &mut |_, kind| match kind {
                Kind::StepEnd | Kind::UsageRecord => proof.take(),
                _ => None,
            })
        })
    }
}

pub(super) fn read_and_commit(
    ledger: &Ledger,
    input: WireInput<'_>,
    mut window: wire_file::Window<'_>,
    mut decode_line: impl FnMut(u64, &[u8]) -> Result<Fact, SyncError>,
) -> Result<wire_file::Receipt, SyncError> {
    if !super::valid_identifier(input.stream) {
        return Err(SyncError::Input(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid stream key",
        )));
    }
    let revision = ledger.source_revision("kimi").map_err(SyncError::Ledger)?;
    let previous = ledger
        .kimi_checkpoint(input.stream)
        .map_err(SyncError::Ledger)?;
    let wire = wire_file::read_batch(
        input.sessions_root,
        input.relative_wire,
        previous.as_ref(),
        wire_file::Selection::Wire,
        &mut window,
    )?;
    let mut receipt = wire.receipt(previous.as_ref());
    if !wire.lines.is_empty() {
        let facts = wire
            .lines
            .into_iter()
            .map(|line| {
                let offset = line.offset;
                let fact = match line.bytes {
                    Some(bytes) => decode_line(offset, &bytes)?,
                    None => Fact::Deferred {
                        reason: "line_too_large".into(),
                        usage: None,
                    },
                };
                Ok((offset, fact))
            })
            .collect::<Result<Vec<_>, SyncError>>()?;
        let batch = ledger::PreparedBatch::Kimi {
            revision,
            previous,
            next: wire.next,
            facts,
        };
        (receipt.flagged_lines, receipt.effects) = ledger
            .commit_file_batch(input.stream, batch, window)
            .map_err(SyncError::Ledger)?;
    }
    Ok(receipt)
}
