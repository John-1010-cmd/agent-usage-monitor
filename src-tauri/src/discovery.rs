//! Metadata-only discovery below explicitly supplied client homes. Never reads environment defaults.
use std::{
    fmt,
    ops::ControlFlow,
    path::{Path, PathBuf},
};

use crate::{
    antigravity, codex, kimi,
    ledger::Ledger,
    preview::{self, MultiScanReport, ScanProgress},
    sync::{Failure, SelectedFile, Source, Status},
};

mod import;
mod reconcile;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod snapshot;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod timing_db;
pub use import::ImportGroup;
pub use reconcile::{FileChange, HistoryFile, HistoryRead, Reconciliation};
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod unix;

#[derive(Default)]
pub struct Roots<'a> {
    pub kimi: Option<&'a Path>,
    pub codex: Option<&'a Path>,
}

/// Explicit client data homes, each containing its own brain/ directory.
/// Selecting one client never implies permission to inspect the other one.
#[derive(Default)]
pub struct AntigravityRoots<'a> {
    pub app: Option<&'a Path>,
    pub ide: Option<&'a Path>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Area {
    Kimi,
    Sessions,
    Archive,
    AntigravityApp,
    AntigravityIde,
}

impl Area {
    pub(crate) fn source(self) -> Source {
        match self {
            Self::Kimi => Source::Kimi,
            Self::Sessions | Self::Archive => Source::Codex,
            Self::AntigravityApp => Source::AntigravityApp,
            Self::AntigravityIde => Source::AntigravityIde,
        }
    }
}

#[derive(Debug, Default, Eq, PartialEq)]
pub enum Directory {
    #[default]
    NotSelected,
    Unavailable(Failure),
    Read {
        candidates: usize,
        issues: Vec<Failure>,
    },
}

pub struct Candidate {
    area: Area,
    relative: PathBuf,
    stream: String,
    horizon: u64,
}

impl fmt::Debug for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Candidate")
            .field("area", &self.area)
            .field("horizon", &self.horizon)
            .finish_non_exhaustive()
    }
}

impl Candidate {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn reviewed_path(&self) -> &Path {
        &self.relative
    }

    pub fn area(&self) -> Area {
        self.area
    }
    pub fn horizon(&self) -> u64 {
        self.horizon
    }
    /// Local file generation for matching trusted evidence and cursors, never an event identity.
    pub fn stream(&self) -> &str {
        &self.stream
    }
}

#[derive(Default)]
pub struct Discovery {
    pub kimi: Directory,
    pub sessions: Directory,
    pub archived_sessions: Directory,
    pub antigravity_app: Directory,
    pub antigravity_ide: Directory,
    files: Vec<Candidate>,
    kimi_home: Option<PathBuf>,
    codex_home: Option<PathBuf>,
    antigravity_app_home: Option<PathBuf>,
    antigravity_ide_home: Option<PathBuf>,
}

impl fmt::Debug for Discovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Discovery")
            .field("kimi", &self.kimi)
            .field("sessions", &self.sessions)
            .field("archived_sessions", &self.archived_sessions)
            .field("antigravity_app", &self.antigravity_app)
            .field("antigravity_ide", &self.antigravity_ide)
            .field("files", &self.files)
            .finish_non_exhaustive()
    }
}

impl Discovery {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn combined(roots: Roots<'_>, desktop: AntigravityRoots<'_>) -> Self {
        let mut found = discover(roots);
        let mut other = discover_antigravity(desktop);
        found.antigravity_app = other.antigravity_app;
        found.antigravity_ide = other.antigravity_ide;
        found.antigravity_app_home = other.antigravity_app_home;
        found.antigravity_ide_home = other.antigravity_ide_home;
        found.files.append(&mut other.files);
        found
    }

    pub fn files(&self) -> &[Candidate] {
        &self.files
    }

    /// Describes enumeration only. A readable directory need not contain any usage.
    pub fn status(&self, source: Source) -> Status {
        let primary = match source {
            Source::Kimi => &self.kimi,
            Source::Codex => &self.sessions,
            Source::AntigravityApp => &self.antigravity_app,
            Source::AntigravityIde => &self.antigravity_ide,
            Source::Claude => return Status::NotSelected,
        };
        let state = match primary {
            Directory::NotSelected => Status::NotSelected,
            Directory::Unavailable(_) => Status::Failed,
            Directory::Read { issues, .. } if issues.is_empty() => Status::ReadThrough,
            Directory::Read { .. } => Status::Incomplete,
        };
        if source == Source::Codex {
            match &self.archived_sessions {
                Directory::Read { issues, .. } if !issues.is_empty() || state == Status::Failed => {
                    return Status::Incomplete;
                }
                Directory::Unavailable(Failure::NotFound) => (),
                Directory::Unavailable(_) if state == Status::ReadThrough => {
                    return Status::Incomplete;
                }
                _ => (),
            }
        }
        state
    }
}

const MAX_ENTRIES: usize = 16_384;

/// Supply absolute homes. Each area freezes file generations and lengths independently.
pub fn discover(roots: Roots<'_>) -> Discovery {
    discover_bounded(roots, MAX_ENTRIES)
}

/// Lower the per-area entry budget (including ignored names). An over-budget area is
/// discarded as a whole, never a filesystem-order-dependent subset of its files.
pub fn discover_bounded(roots: Roots<'_>, max_entries: usize) -> Discovery {
    let limit = max_entries.min(MAX_ENTRIES);
    let mut found = Discovery {
        kimi_home: roots.kimi.map(Path::to_owned),
        codex_home: roots.codex.map(Path::to_owned),
        ..Discovery::default()
    };
    if let Some(home) = roots.kimi {
        found.kimi = enumerate(home, Area::Kimi, &mut found.files, limit);
    }
    if let Some(home) = roots.codex {
        found.sessions = enumerate(home, Area::Sessions, &mut found.files, limit);
        found.archived_sessions = enumerate(home, Area::Archive, &mut found.files, limit);
    }
    found
}

/// Metadata only. Neither a path nor a successful walk establishes a
/// verified client version, transcript format or independent model call.
pub fn discover_antigravity(roots: AntigravityRoots<'_>) -> Discovery {
    discover_antigravity_bounded(roots, MAX_ENTRIES)
}

pub fn discover_antigravity_bounded(roots: AntigravityRoots<'_>, max_entries: usize) -> Discovery {
    let limit = max_entries.min(MAX_ENTRIES);
    let mut found = Discovery {
        antigravity_app_home: roots.app.map(Path::to_owned),
        antigravity_ide_home: roots.ide.map(Path::to_owned),
        ..Discovery::default()
    };
    if roots.app.is_some() && roots.app == roots.ide {
        found.antigravity_app = Directory::Unavailable(Failure::DuplicateStream);
        found.antigravity_ide = Directory::Unavailable(Failure::DuplicateStream);
        return found;
    }
    if let Some(app) = roots.app {
        found.antigravity_app = enumerate(app, Area::AntigravityApp, &mut found.files, limit);
    }
    if let Some(ide) = roots.ide {
        found.antigravity_ide = enumerate(ide, Area::AntigravityIde, &mut found.files, limit);
    }
    // Also reject aliases on case-insensitive volumes and generations
    // observed twice during concurrent moves, before handing out evidence.
    let mut seen = std::collections::BTreeMap::new();
    let mut duplicate_app = false;
    let mut duplicate_ide = false;
    for file in &found.files {
        if let Some(first) = seen.insert(file.stream(), file.area) {
            duplicate_app |= first == Area::AntigravityApp || file.area == Area::AntigravityApp;
            duplicate_ide |= first == Area::AntigravityIde || file.area == Area::AntigravityIde;
        }
    }
    if duplicate_app {
        found.antigravity_app = Directory::Unavailable(Failure::DuplicateStream);
        found.files.retain(|file| file.area != Area::AntigravityApp);
    }
    if duplicate_ide {
        found.antigravity_ide = Directory::Unavailable(Failure::DuplicateStream);
        found.files.retain(|file| file.area != Area::AntigravityIde);
    }
    found
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
use unix::enumerate;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use unix::open_home;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn enumerate(_: &Path, _: Area, _: &mut Vec<Candidate>, _: usize) -> Directory {
    Directory::Unavailable(Failure::Unsupported)
}

/// Each callback attests a completed line at its starting byte offset in this generation.
pub enum Evidence<'a> {
    Kimi(Box<dyn FnMut(u64, kimi::Kind) -> Option<kimi::Binding> + 'a>),
    KimiNested(
        kimi::nested::Profile<'a>,
        Box<dyn FnMut(u64) -> Option<kimi::nested::Evidence> + 'a>,
    ),
    Codex(Box<dyn FnMut(u64) -> Option<codex::Binding> + 'a>),
    Antigravity(Box<dyn FnMut(u64) -> Option<antigravity::Binding> + 'a>),
}

impl Candidate {
    pub(crate) fn alpha<'a>(
        &'a self,
        evidence: &'a mut crate::collector::Evidence,
    ) -> SelectedFile<'a> {
        let root = Path::new("/");
        let stream = self.stream();
        match self.area {
            Area::Kimi => SelectedFile::alpha_kimi(
                kimi::WireInput {
                    sessions_root: root,
                    relative_wire: &self.relative,
                    stream,
                },
                |bytes| evidence.kimi(bytes),
            ),
            Area::Sessions | Area::Archive => SelectedFile::alpha_codex(
                codex::Input {
                    root,
                    relative_jsonl: &self.relative,
                    stream,
                },
                |line, thread| evidence.codex(line, thread),
            ),
            Area::AntigravityApp | Area::AntigravityIde => {
                SelectedFile::unsupported(self.area.source(), stream)
            }
        }
        .discovered(self.horizon)
    }

    pub(crate) fn select<'a>(&'a self, evidence: Option<Evidence<'a>>) -> SelectedFile<'a> {
        // Traverse every component from the filesystem root again, including the approved home.
        let root = Path::new("/");
        let stream = self.stream();
        let wire = kimi::WireInput {
            sessions_root: root,
            relative_wire: &self.relative,
            stream,
        };
        match (self.area, evidence) {
            (Area::Kimi, Some(Evidence::Kimi(bind))) => SelectedFile::kimi(wire, bind),
            (Area::Kimi, Some(Evidence::KimiNested(profile, bind))) => {
                SelectedFile::kimi_nested(wire, profile, bind)
            }
            (Area::Sessions | Area::Archive, Some(Evidence::Codex(bind))) => SelectedFile::codex(
                codex::Input {
                    root,
                    relative_jsonl: &self.relative,
                    stream,
                },
                bind,
            ),
            (Area::AntigravityApp | Area::AntigravityIde, Some(Evidence::Antigravity(bind))) => {
                SelectedFile::antigravity(
                    antigravity::Input {
                        source: self.area.source(),
                        root,
                        relative_jsonl: &self.relative,
                        stream,
                    },
                    bind,
                )
            }
            _ => SelectedFile::unsupported(self.area.source(), stream),
        }
        .discovered(self.horizon)
    }
}

#[derive(Debug)]
pub struct DirectoryPreview<'a> {
    pub discovery: &'a Discovery,
    pub scan: MultiScanReport,
}

impl DirectoryPreview<'_> {
    fn scanned(&self, source: Source) -> &preview::ScannedSource {
        match source {
            Source::Kimi => &self.scan.kimi,
            Source::Codex => &self.scan.codex,
            Source::Claude => &self.scan.claude,
            Source::AntigravityApp => &self.scan.antigravity_app,
            Source::AntigravityIde => &self.scan.antigravity_ide,
        }
    }

    pub fn needs_review(&self, source: Source) -> bool {
        matches!(
            self.discovery.status(source),
            Status::Failed | Status::Incomplete
        ) || self.scanned(source).needs_review()
    }

    /// Includes discovery failures even when all readable files were scanned successfully.
    pub fn status(&self, source: Source) -> Status {
        match (self.discovery.status(source), self.scanned(source).status()) {
            (Status::Failed, _) | (_, Status::Failed) => Status::Failed,
            (Status::Incomplete, _) | (_, Status::Incomplete) => Status::Incomplete,
            (directory, _) => directory,
        }
    }
}

impl Discovery {
    pub fn preview<'a, 'e>(
        &'a self,
        ledger: &Ledger,
        mut evidence: impl FnMut(&'a Candidate) -> Option<Evidence<'e>>,
        progress: impl FnMut(usize, ScanProgress) -> ControlFlow<()>,
    ) -> Result<DirectoryPreview<'a>, Failure> {
        let inputs = self
            .files
            .iter()
            .map(|file| file.select(evidence(file)))
            .collect();
        let scan = preview::scan_files(ledger, inputs, progress)?;
        Ok(DirectoryPreview {
            discovery: self,
            scan,
        })
    }
}
