//! One process-local generation per source. The key binds both the native
//! layout (e.g. Kimi agent) and the already-opened, owner-checked file.
//! No file, path, unfinished line or parser buffer is held across scans.
use super::{Candidate, Error, FileStats, Pending, Source, ag, check, hash_bytes, unavailable};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, Metadata},
    io::{Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool},
};

pub(super) type Key = [u8; 32];
pub(super) type Entries = BTreeMap<Key, Entry>;

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) stage: Arc<Pending>,
    pub(super) timing: Option<ag::Timings>,
    pub(super) oversize: u32,
    pub(super) tail: bool,
    pub(super) stamp: Key,
    pub(super) bytes: u64,
    pub(super) digest: Key,
}

pub(super) struct Version {
    key: Key,
    stamp: Key,
    bytes: u64,
    prior: Option<Entry>,
}

impl Version {
    pub(super) fn lookup(item: &Candidate, meta: &Metadata, previous: &Entries) -> Self {
        let mut hash = Sha256::new();
        for n in [
            meta.len(),
            meta.mtime() as u64,
            meta.mtime_nsec() as u64,
            meta.ctime() as u64,
            meta.ctime_nsec() as u64,
        ] {
            hash.update(n.to_le_bytes());
        }
        let stamp = hash.finalize().into();
        // Keep identity separate from mutable metadata so a larger version
        // can find its old stage. The stream includes device, inode and
        // creation time where available. Layout changes force a fresh scan.
        let mut hash = Sha256::new();
        hash.update(item.stream.as_bytes());
        hash.update(item.relative.as_os_str().as_encoded_bytes());
        let key = hash.finalize().into();
        Self {
            key,
            stamp,
            bytes: meta.len(),
            prior: previous.get(&key).cloned(),
        }
    }

    fn exact(&self) -> Option<&Entry> {
        self.prior
            .as_ref()
            .filter(|e| e.stamp == self.stamp && e.bytes == self.bytes)
    }

    pub(super) fn restore(&self, stage: &mut Pending, stats: &mut FileStats) -> bool {
        let Some(entry) = self.exact() else {
            return false;
        };
        entry.apply(stage, stats);
        true
    }

    pub(super) fn resume_append(
        &self,
        file: &mut File,
        stage: &mut Pending,
        stats: &mut FileStats,
        cancel: &AtomicBool,
    ) -> Result<(), Error> {
        // A partial last row is never retained, so parse it again from
        // scratch when completed. Never resume across a different header.
        let Some(old) = self
            .prior
            .as_ref()
            .filter(|e| !e.tail && e.bytes > 0 && e.bytes < self.bytes && e.bytes >= stats.bytes)
        else {
            return Ok(());
        };
        let mut digest = stats.digest.clone();
        hash_bytes(file, old.bytes - stats.bytes, &mut digest, cancel)?;
        let prefix: Key = digest.clone().finalize().into();
        if prefix != old.digest {
            // Preserve the newly checked header and start over after it.
            file.seek(SeekFrom::Start(stats.bytes))
                .map_err(unavailable)?;
            return Ok(());
        }
        check(cancel)?;
        old.apply(stage, stats);
        stats.bytes = old.bytes;
        stats.digest = digest;
        #[cfg(test)]
        {
            stats.resumed_at = old.bytes;
        }
        Ok(())
    }
}

impl Entry {
    fn apply(&self, stage: &mut Pending, stats: &mut FileStats) {
        match (stage, self.stage.as_ref()) {
            (Pending::Standard(current), Pending::Standard(old)) => *current = old.clone(),
            (Pending::Antigravity(current), Pending::Antigravity(old)) => {
                *current = old.projected(Some(current));
            }
            _ => unreachable!("cache entries are partitioned by source"),
        }
        stats.oversize = self.oversize;
        stats.tail = self.tail;
    }
}

#[derive(Default)]
struct State {
    epoch: u64,
    sources: BTreeMap<Source, Arc<Entries>>,
}

#[derive(Default)]
pub(super) struct Cache(Mutex<State>);

pub(super) fn capacity(source: Source) -> usize {
    if source == Source::Codex {
        96_000
    } else {
        32_000
    }
}

impl Cache {
    pub(super) fn current(&self, source: Source) -> Option<Arc<Entries>> {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.sources.get(&source).cloned()
    }

    pub(super) fn seed(&self, source: Source, entries: Entries) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state
            .sources
            .entry(source)
            .or_insert_with(|| Arc::new(entries));
    }

    pub(super) fn clear(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.epoch = state.epoch.wrapping_add(1);
        state.sources.clear();
    }

    pub(super) fn begin(&self, source: Source) -> Scan<'_> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Scan {
            owner: self,
            source,
            epoch: state.epoch,
            previous: state.sources.entry(source).or_default().clone(),
            next: Entries::new(),
            // Count retained map/set elements and file overhead, independent
            // of the amount of discarded text. Never limit the actual scan.
            remaining: capacity(source),
        }
    }
}

pub(super) struct Scan<'a> {
    owner: &'a Cache,
    source: Source,
    epoch: u64,
    pub(super) previous: Arc<Entries>,
    next: Entries,
    remaining: usize,
}

impl Scan<'_> {
    pub(super) fn retain(
        &mut self,
        version: Option<Version>,
        stage: &mut Pending,
        stats: &FileStats,
        home: &Path,
        cancel: &AtomicBool,
    ) -> Result<(), Error> {
        let cost = 6 + match &*stage {
            Pending::Standard(s) => s.cache_weight(),
            Pending::Antigravity(s) => s.cache_weight(),
        };
        // Save the transcript before attaching auxiliary evidence. A changed
        // database or WAL must not reuse timings from the last refresh.
        let mut saved = version.filter(|_| cost <= self.remaining).map(|v| {
            self.remaining -= cost;
            let entry = v.exact().cloned().unwrap_or_else(|| Entry {
                stage: Arc::new(match &*stage {
                    Pending::Standard(s) => Pending::Standard(s.clone()),
                    Pending::Antigravity(s) => Pending::Antigravity(s.projected(None)),
                }),
                timing: None,
                oversize: stats.oversize,
                tail: stats.tail,
                stamp: v.stamp,
                bytes: stats.bytes,
                digest: stats.digest.clone().finalize().into(),
            });
            (v.key, entry)
        });
        if self.source == Source::AntigravityApp
            && let Pending::Antigravity(app) = stage
        {
            let timing = app.attach_timing(
                home,
                cancel,
                saved.as_ref().and_then(|(_, e)| e.timing.as_ref()),
            );
            check(cancel)?;
            if let Some((_, entry)) = &mut saved {
                entry.timing = timing;
            }
        }
        if let Some((key, entry)) = saved {
            self.next.insert(key, entry);
        }
        Ok(())
    }

    pub(super) fn publish(self, cancel: &AtomicBool) -> Result<(), Error> {
        let mut state = self.owner.0.lock().unwrap_or_else(|e| e.into_inner());
        check(cancel)?;
        if state.epoch != self.epoch {
            return Err(Error::Cancelled);
        }
        if let Some(slot) = state.sources.get_mut(&self.source)
            && Arc::ptr_eq(slot, &self.previous)
        {
            *slot = Arc::new(self.next);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
