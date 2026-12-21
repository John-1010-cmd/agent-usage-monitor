//! A single atomic pointer selects a fully synced generation. Old databases,
//! sealed rollback backups and interrupted staging directories are never reused.
use super::*;
use crate::{
    catalog::Catalog,
    ledger::{
        PreviewEpoch,
        maintenance::{self, Report},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{CStr, CString},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const POINTER: &CStr = c"active-store.json";
const REQUIRED: &CStr = c"active-store.required";
const PREFIX: &str = "generation-";
const TTL: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Active {
    version: u32,
    pub(super) generation: String,
    files: Option<(Id, Id)>,
    rollback_sha256: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pointer {
    active: Active,
    sha256: String,
}

fn digest(value: &impl Serialize) -> Result<String> {
    Ok(maintenance::digest(
        &serde_json::to_vec(value).map_err(|_| Error::Corrupt)?,
    ))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Active {
    fn legacy() -> Self {
        Self {
            version: 1,
            generation: SUBDIRECTORY.into(),
            files: None,
            rollback_sha256: None,
        }
    }

    // The legacy directory name is shared by every root. Bind its public
    // token to the selected files without persisting a path or writing a
    // marker merely to open a pre-existing ledger.
    pub(super) fn token(&self, root: Id, folder: Id, database: Id) -> Result<String> {
        if self.generation == SUBDIRECTORY {
            Ok(format!("initial-{}", digest(&(root, folder, database))?))
        } else {
            Ok(self.generation.clone())
        }
    }

    pub(super) fn matches(&self, folder: Id, database: Id) -> bool {
        self.files.is_none_or(|files| files == (folder, database))
    }

    fn encode(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(&Pointer {
            active: self.clone(),
            sha256: digest(self)?,
        })
        .map_err(|_| Error::Corrupt)
    }

    fn required(dir: &Dir<'_>) -> Result<bool> {
        match dir.bytes(REQUIRED, 8) {
            Ok(bytes) if bytes == b"v1" => Ok(true),
            Ok(_) => Err(Error::Corrupt),
            Err(Error::Missing) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(super) fn read(root: &Path) -> Result<Self> {
        let dir = Dir::existing(root)?;
        let required = Self::required(&dir)?;
        let bytes = match dir.bytes(POINTER, 4096) {
            Err(Error::Missing) if !required => return Ok(Self::legacy()),
            Err(Error::Missing) => return Err(Error::Corrupt),
            other => other?,
        };
        let Pointer { active, sha256 } =
            serde_json::from_slice(&bytes).map_err(|_| Error::Corrupt)?;
        if active.version != 1 {
            return Err(Error::Incompatible);
        }
        if digest(&active)? != sha256 || bytes != active.encode()? {
            return Err(Error::Corrupt);
        }
        if active != Self::legacy()
            && !(required
                && active.files.is_some()
                && active
                    .generation
                    .strip_prefix(PREFIX)
                    .is_some_and(valid_digest)
                && active.rollback_sha256.as_deref().is_some_and(valid_digest))
        {
            return Err(Error::Corrupt);
        }
        dir.recheck()?;
        Ok(active)
    }
}

/// Owns the sole store lock, including while the caller reviews the two reports.
/// Dropping a plan leaves the old generation selected. Reopen after cancellation
/// or an error, especially if a directory sync failed just after the swap.
pub struct Activation {
    store: Store,
    base: Catalog,
    path: PathBuf,
    candidate_id: Id,
    candidate: Report,
    current: Report,
    epoch: PreviewEpoch,
    nonce: String,
    prepared: ReviewClock,
}

struct ReviewClock {
    monotonic: Instant,
    wall: SystemTime,
}

impl ReviewClock {
    fn check_at(&self, monotonic: Instant, wall: SystemTime) -> Result<()> {
        // Some system monotonic clocks pause during sleep. A backwards
        // clock reading also invalidates a destructive-operation review.
        if monotonic
            .checked_duration_since(self.monotonic)
            .is_none_or(|d| d >= TTL)
            || wall.duration_since(self.wall).map_or(true, |d| d >= TTL)
        {
            return Err(Error::Changed);
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        self.check_at(Instant::now(), SystemTime::now())
    }
}

fn backup_path(root: &Path, nonce: &str) -> PathBuf {
    root.join(format!("backup-{nonce}"))
}

impl Store {
    pub fn rollback_backup(&self) -> Option<PathBuf> {
        self.active
            .generation
            .strip_prefix(PREFIX)
            .map(|nonce| backup_path(&self.root, nonce))
    }

    /// Restores may intentionally predate current data. A Codex rebuild must
    /// instead match a fresh snapshot of the exact live ledger and prices.
    pub fn prepare_activation(self, candidate: &Path, base: &Catalog) -> Result<Activation> {
        if candidate
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("candidate-"))
            .is_none_or(str::is_empty)
        {
            return Err(Error::UnsafePath);
        }
        self.prepare(candidate, base, None)
    }

    /// Rollback is another activation, never a pointer rewind to a writable
    /// retired database. It gets its own new generation and undo backup.
    pub fn prepare_rollback(self, base: &Catalog) -> Result<Activation> {
        let path = self.rollback_backup().ok_or(Error::Missing)?;
        let expected = self.active.rollback_sha256.clone().ok_or(Error::Corrupt)?;
        self.prepare(&path, base, Some(expected))
    }

    fn prepare(self, path: &Path, base: &Catalog, rollback: Option<String>) -> Result<Activation> {
        let epoch = maintenance::epoch(self.ledger()?)?;
        let candidate_id = check_directory(path)?;
        let candidate = maintenance::inspect(path, base)?.report().clone();
        if let Some(expected) = rollback
            && expected != digest(&candidate)?
        {
            return Err(Error::Changed);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Storage)?;
        let nonce = digest(&(
            std::process::id(),
            self.instance_id(),
            now.as_secs(),
            now.subsec_nanos(),
        ))?;
        let current = self.backup(&backup_path(&self.root, &nonce), base)?;
        if candidate.rebuilt_from_sha256.as_ref().is_some_and(|from| {
            from != &current.ledger_sha256
                || candidate.override_sha256 != current.override_sha256
                || candidate.active_catalog_sha256 != current.active_catalog_sha256
        }) || maintenance::epoch(self.ledger()?)? != epoch
            || check_directory(path)? != candidate_id
        {
            return Err(Error::Changed);
        }
        Ok(Activation {
            store: self,
            base: base.clone(),
            path: path.to_owned(),
            candidate_id,
            candidate,
            current,
            epoch,
            nonce,
            prepared: ReviewClock {
                monotonic: Instant::now(),
                wall: SystemTime::now(),
            },
        })
    }
}

impl Activation {
    pub fn current(&self) -> &Report {
        &self.current
    }

    pub fn candidate(&self) -> &Report {
        &self.candidate
    }

    fn reviewed(&self) -> Result<maintenance::RestorePreview<'_>> {
        let candidate = maintenance::inspect(&self.path, &self.base)?;
        if candidate.report() != &self.candidate
            || check_directory(&self.path)? != self.candidate_id
        {
            return Err(Error::Changed);
        }
        Ok(candidate)
    }

    fn publish(&self, next: &Active) -> Result<()> {
        let dir = Dir::existing(&self.store.root)?;
        let replace = |suffix: &str, name: &CStr, bytes: &[u8]| -> Result<()> {
            let temp = CString::new(format!(".active-store-{}-{suffix}", self.nonce))
                .map_err(|_| Error::UnsafePath)?;
            dir.write(&temp, bytes)?;
            self.store.ledger()?;
            self.prepared.check()?;
            dir.replace(&temp, name)
        };
        // Bootstrap the old selection before requiring a pointer. A crash
        // after either operation therefore still selects the old database.
        if !Active::required(&dir)? {
            if self.store.active != Active::legacy() {
                return Err(Error::Changed);
            }
            replace("legacy", POINTER, &self.store.active.encode()?)?;
            replace("required", REQUIRED, b"v1")?;
        }
        replace("next", POINTER, &next.encode()?)
    }

    pub fn confirm(self) -> Result<Store> {
        self.store.ledger()?;
        self.prepared.check()?;
        let generation = format!("{PREFIX}{}", self.nonce);
        let path = self.store.root.join(&generation);
        self.reviewed()?.stage(&path)?;
        let folder_id = check_directory(&path)?;
        let dir = Dir::existing(&path)?;
        let database_id = inspect(&dir)?;
        let db = checked_database(&dir, database_id)?;
        let active = Active {
            version: 1,
            generation,
            files: Some((folder_id, database_id)),
            rollback_sha256: Some(digest(&self.current)?),
        };
        let instance = next_instance()?;
        let backup = backup_path(&self.store.root, &self.nonce);
        if maintenance::inspect(&backup, &self.base)?.report() != &self.current {
            return Err(Error::Changed);
        }
        self.reviewed()?;
        {
            // Checksum only before either SQLite writer barrier. Closing a
            // plain DB descriptor while holding POSIX locks releases them.
            let staged = maintenance::epoch(&db)?;
            let (bytes, digest) = dir.checksum(false)?;
            if (bytes, &digest) != (self.candidate.ledger_bytes, &self.candidate.ledger_sha256) {
                return Err(Error::Changed);
            }
            let _next_guard = maintenance::guard(&db, &staged)?;
            let _guard = maintenance::guard(self.store.ledger()?, &self.epoch)?;
            maintenance::check_override(
                &self.store.directory(),
                self.current.override_sha256.as_deref(),
            )?;
            maintenance::check_override(&path, self.candidate.override_sha256.as_deref())?;
            if check_directory(&path)? != folder_id || inspect(&dir)? != database_id {
                return Err(Error::Changed);
            }
            self.prepared.check()?;
            self.publish(&active)?;
        }
        drop(self.store.db);
        let store = Store {
            db,
            root: self.store.root,
            owner: self.store.owner,
            folder_id,
            database_id,
            generation: active.generation.clone(),
            active,
            instance,
        };
        store.ledger()?;
        Ok(store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_expires_on_either_clock_or_wall_time_rollback() {
        let monotonic = Instant::now();
        let wall = UNIX_EPOCH + Duration::from_secs(1000);
        let clock = ReviewClock { monotonic, wall };
        let short = Duration::from_secs(1);
        assert_eq!(clock.check_at(monotonic + short, wall + short), Ok(()));
        assert_eq!(
            clock.check_at(monotonic + short, wall + TTL),
            Err(Error::Changed)
        );
        assert_eq!(
            clock.check_at(monotonic + TTL, wall + short),
            Err(Error::Changed)
        );
        assert_eq!(
            clock.check_at(monotonic + short, wall - short),
            Err(Error::Changed)
        );
    }
}
