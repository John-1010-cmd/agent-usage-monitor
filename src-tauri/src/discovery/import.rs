//! Bounded groups over one immutable discovery result. No path is accepted by
//! this layer. Every group has its own preview, ledger generation and consent.
use super::{Area, Candidate, Directory, Discovery, Evidence};
use crate::{
    ledger::Ledger,
    preview::{self, FilesPreview, ScanProgress},
    sync::Failure,
};
use std::{collections::BTreeSet, ops::ControlFlow};

pub struct ImportGroup<'a> {
    first: usize,
    files: &'a [Candidate],
    bytes: u64,
}

impl Discovery {
    /// Restrict a private historical snapshot to explicit discovery indices.
    /// Keep directory errors intact. Only the frozen candidates are filtered.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn retain_indices(&mut self, indices: &[usize]) -> Result<(), Failure> {
        if indices.is_empty()
            || indices.last().is_some_and(|i| *i >= self.files.len())
            || indices.windows(2).any(|w| w[0] >= w[1])
        {
            return Err(Failure::InvalidSelection);
        }
        let mut i = 0;
        let mut selected = indices.iter().copied().peekable();
        self.files.retain(|_| {
            let keep = selected.next_if_eq(&i).is_some();
            i += 1;
            keep
        });
        Ok(())
    }

    /// Validate all discovered areas before returning any work. A missing
    /// optional archive is allowed. Never silently skip a file or a bad root.
    /// A caller can lower the group size after an expensive group hit a limit.
    pub fn import_groups(&self, max_files: usize) -> Result<Vec<ImportGroup<'_>>, Failure> {
        if max_files == 0 {
            return Err(Failure::InvalidSelection);
        }
        for (area, directory) in [
            (Area::Kimi, &self.kimi),
            (Area::Sessions, &self.sessions),
            (Area::Archive, &self.archived_sessions),
            (Area::AntigravityApp, &self.antigravity_app),
            (Area::AntigravityIde, &self.antigravity_ide),
        ] {
            match directory {
                Directory::Unavailable(Failure::NotFound) if area == Area::Archive => (),
                Directory::Unavailable(error) => return Err(*error),
                Directory::Read { issues, .. } if !issues.is_empty() => return Err(issues[0]),
                _ => (),
            }
        }
        let cap = max_files.min(preview::MAX_IMPORT_FILES);
        let mut groups = Vec::new();
        let mut generations = BTreeSet::new();
        let mut first = 0;
        let mut bytes = 0;
        for (index, candidate) in self.files.iter().enumerate() {
            if candidate.horizon > preview::MAX_IMPORT_BYTES {
                return Err(Failure::PreviewLimit);
            }
            if !generations.insert(candidate.stream()) {
                return Err(Failure::DuplicateStream);
            }
            if index - first == cap || bytes + candidate.horizon > preview::MAX_IMPORT_BYTES {
                groups.push(ImportGroup {
                    first,
                    files: &self.files[first..index],
                    bytes,
                });
                first = index;
                bytes = 0;
            }
            bytes += candidate.horizon;
        }
        if first < self.files.len() {
            groups.push(ImportGroup {
                first,
                files: &self.files[first..],
                bytes,
            });
        }
        Ok(groups)
    }
}

impl ImportGroup<'_> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn frozen(first: usize, files: &[Candidate]) -> ImportGroup<'_> {
        ImportGroup {
            first,
            files,
            bytes: files.iter().map(Candidate::horizon).sum(),
        }
    }

    pub fn first_index(&self) -> usize {
        self.first
    }

    pub fn files(&self) -> &[Candidate] {
        self.files
    }

    pub fn frozen_bytes(&self) -> u64 {
        self.bytes
    }

    /// Progress indices are relative to Discovery::files. FileReport indices
    /// in the returned plan are local to this group. Build the next plan only
    /// after the previous one has committed, so duplicate keys are folded
    /// against the actual ledger and stale parallel plans are rejected.
    pub fn plan<'a, 'db, 'e>(
        &'a self,
        ledger: &'db Ledger,
        mut evidence: impl FnMut(&'a Candidate) -> Option<Evidence<'e>>,
        mut progress: impl FnMut(usize, ScanProgress) -> ControlFlow<()>,
    ) -> Result<FilesPreview<'db>, Failure> {
        let inputs = self
            .files
            .iter()
            .map(|file| file.select(evidence(file)))
            .collect();
        preview::plan_import(ledger, inputs, |index, state| {
            progress(self.first + index, state)
        })
    }
}
