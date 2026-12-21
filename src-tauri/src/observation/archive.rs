//! Two bounded snapshots of the same explicitly selected Kimi inputs. No
//! polling, path discovery or persistent identity map between observations.
use super::{Error, Report, Tool, Witness, comparison, snapshots, tail::Tail};
use serde::Serialize;
use std::{
    path::Path,
    time::{Duration, Instant},
};

pub struct ArchiveSet {
    inputs: Vec<Tail>,
    before: Vec<(Report, Vec<Witness>)>,
    expires: Instant,
}

#[derive(Serialize)]
pub struct ArchiveReport {
    files: Vec<FilePair>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FilePair {
    before: Report,
    after: Report,
    content_changed: bool,
    keys: comparison::SnapshotKeys,
}

impl ArchiveSet {
    /// The caller must obtain permission for both reads before creating this set.
    pub fn start(tool: Tool, paths: &[&Path], version: &str) -> Result<Self, Error> {
        if tool != Tool::Kimi {
            return Err(Error::Unsupported);
        }
        let mut inputs = Tail::pin_snapshots(tool, paths, version)?;
        let before = snapshots(tool, &mut inputs, None)?;
        Ok(Self {
            inputs,
            before,
            expires: Instant::now() + Duration::from_secs(120),
        })
    }

    /// Only the same pinned inputs are eligible. A failed comparison consumes
    /// this set; retries always require a fresh pair of authorized snapshots.
    pub fn finish_before(mut self, deadline: Instant) -> Result<ArchiveReport, Error> {
        let deadline = self.expires.min(deadline);
        let initial: Vec<_> = self.inputs.iter().map(Tail::snapshot_digest).collect();
        for input in &mut self.inputs {
            input.next_snapshot(deadline)?;
        }
        let after = snapshots(Tool::Kimi, &mut self.inputs, Some(deadline))?;
        let files = self
            .before
            .into_iter()
            .zip(after)
            .zip(initial)
            .zip(self.inputs)
            .map(
                |((((before, old), (after, new)), digest), input)| FilePair {
                    before,
                    after,
                    content_changed: digest != input.snapshot_digest(),
                    keys: comparison::snapshot_keys(old, new),
                },
            )
            .collect();
        if Instant::now() >= deadline {
            return Err(Error::Changed);
        }
        Ok(ArchiveReport { files })
    }
}
