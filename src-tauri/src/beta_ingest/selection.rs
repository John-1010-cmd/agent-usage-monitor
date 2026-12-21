use crate::{
    discovery::{AntigravityRoots, Discovery, Roots, open_home},
    sync::{Failure, Source},
};
use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

struct Home {
    path: PathBuf,
    // Keep the inode alive. A new folder at the old path requires re-selection.
    pin: File,
}

fn identity(dir: &File) -> Result<(u64, u64), Failure> {
    let meta = dir.metadata().map_err(|_| Failure::FileChanged)?;
    Ok((meta.dev(), meta.ino()))
}

fn isolated(path: &Path) -> bool {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Some(project) = manifest.parent() else {
        return false;
    };
    [project.join(".work"), manifest.join("target/tmp")]
        .iter()
        .any(|allowed| {
            path.strip_prefix(allowed).is_ok_and(|suffix| {
                !suffix.as_os_str().is_empty()
                    && suffix
                        .components()
                        .all(|c| matches!(c, Component::Normal(_)))
            })
        })
}

pub(super) struct Homes([Option<Home>; 4]);

impl Homes {
    pub(super) fn new(roots: Roots<'_>, desktop: AntigravityRoots<'_>) -> Result<Self, Failure> {
        let selected = [roots.kimi, roots.codex, desktop.app, desktop.ide];
        if selected.iter().all(Option::is_none)
            || selected.iter().flatten().any(|path| !isolated(path))
        {
            return Err(Failure::InvalidSelection);
        }
        Self::pin(selected)
    }

    /// Called only after exact capability, evidence provider and native
    /// consent checks. Never broaden a grant to adjacent client homes.
    pub(super) fn client(source: Source, root: &Path) -> Result<Self, Failure> {
        if !root.is_absolute() || root.parent().is_none() || isolated(root) {
            return Err(Failure::InvalidSelection);
        }
        let index = match source {
            Source::Kimi => 0,
            Source::Codex => 1,
            Source::AntigravityApp => 2,
            Source::AntigravityIde => 3,
            Source::Claude => return Err(Failure::Unsupported),
        };
        let mut selected = [None; 4];
        selected[index] = Some(root);
        Self::pin(selected)
    }

    fn pin(selected: [Option<&Path>; 4]) -> Result<Self, Failure> {
        let mut homes: [Option<Home>; 4] = std::array::from_fn(|_| None);
        for (i, root) in selected.into_iter().enumerate() {
            let Some(path) = root else {
                continue;
            };
            let pin = open_home(path)?;
            for prior in homes.iter().flatten() {
                if path.starts_with(&prior.path)
                    || prior.path.starts_with(path)
                    || identity(&pin)? == identity(&prior.pin)?
                {
                    return Err(Failure::DuplicateStream);
                }
            }
            homes[i] = Some(Home {
                path: path.to_owned(),
                pin,
            });
        }
        Ok(Self(homes))
    }

    pub(super) fn check(&self) -> Result<(), Failure> {
        for home in self.0.iter().flatten() {
            if identity(&open_home(&home.path)?)? != identity(&home.pin)? {
                return Err(Failure::FileChanged);
            }
        }
        Ok(())
    }

    pub(super) fn discover(&self) -> Result<Discovery, Failure> {
        self.check()?;
        let [kimi, codex, app, ide] = self
            .0
            .each_ref()
            .map(|h| h.as_ref().map(|h| h.path.as_path()));
        let found = Discovery::combined(Roots { kimi, codex }, AntigravityRoots { app, ide });
        self.check()?;
        Ok(found)
    }
}
