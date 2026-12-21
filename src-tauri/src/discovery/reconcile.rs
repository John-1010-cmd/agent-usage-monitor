use std::collections::BTreeMap;

use super::{Area, DirectoryPreview, Discovery};
use crate::{
    preview::ScannedFile,
    sync::{Failure, Outcome, Source},
};

/// Metadata relative to the previous enumeration. Indices refer to Discovery::files().
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileChange {
    Uncompared,
    Appeared,
    Same { previous: usize },
    Moved { previous: usize, from: Area },
    Replaced { previous: usize },
}

/// All directory previews are historical, including appends beyond a prior horizon.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryRead {
    FromStart,
    Resumed {
        from: u64,
    },
    CaughtUp {
        through: u64,
    },
    /// The file generation, length or prefix failed validation. Never rewind this stream.
    RepreviewRequired,
    Excluded(Failure),
}

impl HistoryRead {
    fn verified(file: &ScannedFile) -> Self {
        if let Outcome::Failed(error) = file.outcome {
            return match error {
                Failure::FileChanged => Self::RepreviewRequired,
                other => Self::Excluded(other),
            };
        }
        let progress = file.progress.expect("verified file");
        match progress.start {
            0 => Self::FromStart,
            through if through == progress.horizon && !file.appended => Self::CaughtUp { through },
            from => Self::Resumed { from },
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct HistoryFile {
    pub index: usize,
    pub change: FileChange,
    pub read: HistoryRead,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Reconciliation {
    pub files: Vec<HistoryFile>,
    /// Previous indices not seen in this enumeration. None when no comparison is possible.
    pub missing: Option<Vec<usize>>,
    pub needs_review: bool,
}

impl DirectoryPreview<'_> {
    /// Compare complete enumerations of the same selected home. Pass None after restart.
    /// The previous list explains movement only. It never supplies a cursor or evidence.
    pub fn reconcile(&self, source: Source, previous: Option<&Discovery>) -> Reconciliation {
        let scanned = self.scanned(source);
        let comparable = previous.filter(|old| {
            self.discovery.status(source) == crate::sync::Status::ReadThrough
                && old.status(source) == crate::sync::Status::ReadThrough
                && !scanned
                    .files
                    .iter()
                    .any(|f| f.outcome == Outcome::Failed(Failure::DuplicateStream))
                && match source {
                    Source::Kimi => old.kimi_home == self.discovery.kimi_home,
                    Source::Codex => old.codex_home == self.discovery.codex_home,
                    Source::AntigravityApp => {
                        old.antigravity_app_home == self.discovery.antigravity_app_home
                    }
                    Source::AntigravityIde => {
                        old.antigravity_ide_home == self.discovery.antigravity_ide_home
                    }
                    Source::Claude => false,
                }
        });
        let mut prior = comparable.and_then(|old| {
            let mut paths = BTreeMap::new();
            let mut generations = BTreeMap::new();
            for (index, file) in old.files.iter().enumerate() {
                if file.area.source() != source {
                    continue;
                }
                // A move between directory walks can expose one generation twice.
                if generations.insert(file.stream(), (index, file)).is_some()
                    || paths.insert(&file.relative, index).is_some()
                {
                    return None;
                }
            }
            Some((generations, paths))
        });
        let mut files = Vec::with_capacity(scanned.files.len());
        for file in &scanned.files {
            let current = &self.discovery.files[file.index];
            let change = if let Some((generations, paths)) = &mut prior {
                match generations.remove(current.stream()) {
                    Some((previous, old)) if old.relative != current.relative => {
                        FileChange::Moved {
                            previous,
                            from: old.area,
                        }
                    }
                    Some((previous, _)) => FileChange::Same { previous },
                    None if let Some(&previous) = paths.get(&current.relative) => {
                        FileChange::Replaced { previous }
                    }
                    None => FileChange::Appeared,
                }
            } else {
                FileChange::Uncompared
            };
            files.push(HistoryFile {
                index: file.index,
                change,
                read: HistoryRead::verified(file),
            });
        }
        let missing = prior.map(|(rest, _)| {
            let mut indices: Vec<_> = rest.into_values().map(|(index, _)| index).collect();
            indices.sort_unstable();
            indices
        });
        let needs_review = self.needs_review(source)
            || missing.as_ref().is_some_and(|indices| !indices.is_empty());
        Reconciliation {
            files,
            missing,
            needs_review,
        }
    }
}
