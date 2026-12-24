//! Only the native candidate uses this store. The first record is a dated,
//! display-only preview. Subsequent records are disposable pre-deduplication
//! projections. No preview is ever passed into a new scan as accounting data.
use super::super::{Overview, disk, read_batch};
use super::{
    Client, Error, Pending, Snapshot, Source, ag,
    cache::{Cache, Entries, Entry, Key},
    check, read_with_cache, usage_snapshot,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool},
};

#[derive(Default)]
struct Publication {
    epoch: u64,
    saved: BTreeMap<Source, Key>,
}

/// One instance per native foreground controller. Never shared with the CLI,
/// samples or the import/ledger paths.
#[derive(Default)]
pub struct CandidateCache {
    memory: Cache,
    publication: Mutex<Publication>,
}

#[derive(Serialize, Deserialize)]
struct Header {
    key: Key,
    stamp: Key,
    digest: Key,
    bytes: u64,
    oversize: u32,
    tail: bool,
    timing: Option<ag::Timings>,
}

// Bound encoding before allocation, even for a single very large projection.
#[derive(Default)]
struct Buffer(Vec<u8>);
impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > disk::CAP - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn append(out: &mut Buffer, key: Key, entry: &Entry) -> io::Result<()> {
    let header = Header {
        key,
        stamp: entry.stamp,
        digest: entry.digest,
        bytes: entry.bytes,
        oversize: entry.oversize,
        tail: entry.tail,
        timing: entry.timing.clone(),
    };
    // Compact JSON escapes literal newlines and tabs inside strings. The
    // preview can be decoded without materializing any file projections.
    out.write_all(b"\n")?;
    serde_json::to_writer(&mut *out, &header)?;
    out.write_all(b"\t")?;
    match &*entry.stage {
        Pending::Standard(stage) => stage.save_projection(out)?,
        Pending::Antigravity(stage) => stage.save_projection(out)?,
    }
    Ok(())
}

fn encode(key: Key, snapshot: &Snapshot, files: &Entries, cancel: &AtomicBool) -> Option<Vec<u8>> {
    let mut out = Buffer(key.to_vec());
    serde_json::to_writer(&mut out, snapshot).ok()?;
    append_files(&mut out, files, cancel)?;
    Some(out.0)
}

fn append_files(out: &mut Buffer, files: &Entries, cancel: &AtomicBool) -> Option<()> {
    for (key, entry) in files {
        check(cancel).ok()?;
        let start = out.0.len();
        if append(out, *key, entry).is_err() {
            // An uncached file is parsed normally on the next launch.
            out.0.truncate(start);
            // A single oversized projection must not evict all later files.
            if disk::CAP - start < 1024 {
                break;
            }
        }
    }
    Some(())
}

fn preview(client: Client, data: &[u8]) -> Option<Snapshot> {
    let bytes = data.get(32..)?.split(|b| *b == b'\n').next()?;
    let snapshot: Snapshot = serde_json::from_slice(bytes).ok()?;
    (snapshot.source == client && snapshot.history.is_some() && snapshot.fields.len() == 5)
        .then_some(snapshot)
}

fn decode(source: Source, data: &[u8], cancel: &AtomicBool) -> Option<Entries> {
    let mut entries = Entries::new();
    let mut budget = super::cache::capacity(source);
    for row in data.get(32..)?.split(|b| *b == b'\n').skip(1) {
        check(cancel).ok()?;
        let split = row.iter().position(|b| *b == b'\t')?;
        let header: Header = serde_json::from_slice(&row[..split]).ok()?;
        let body = &row[split + 1..];
        if header.bytes == 0 || (header.timing.is_some() && source != Source::AntigravityApp) {
            return None;
        }
        let stage = match source {
            Source::AntigravityApp => Pending::Antigravity(ag::Stage::restore_projection(body)?),
            Source::Kimi | Source::Codex => Pending::Standard(Box::new(
                usage_snapshot::Stage::restore_projection(source, body)?,
            )),
            _ => return None,
        };
        budget = budget.checked_sub(
            6 + match &stage {
                Pending::Standard(s) => s.cache_weight(),
                Pending::Antigravity(s) => s.cache_weight(),
            },
        )?;
        let entry = Entry {
            stage: Arc::new(stage),
            timing: header.timing,
            oversize: header.oversize,
            tail: header.tail,
            stamp: header.stamp,
            bytes: header.bytes,
            digest: header.digest,
        };
        if entries.insert(header.key, entry).is_some() {
            return None;
        }
    }
    Some(entries)
}

// With an unchanged scan, avoid rewriting megabytes merely to bump a clock.
// Include the local reporting day so yesterday's preview expires at midnight.
fn signature(snapshot: &Snapshot, files: &Entries) -> Option<Key> {
    let mut hash = Sha256::new();
    hash.update(((snapshot.as_of_ms + 8 * 3_600_000) / 86_400_000).to_le_bytes());
    for (id, file) in files {
        hash.update(id);
        hash.update(file.stamp);
        if let Some(timing) = &file.timing {
            hash.update(serde_json::to_vec(timing).ok()?);
        }
    }
    let mut display = Buffer::default();
    serde_json::to_writer(
        &mut display,
        &(
            &snapshot.coverage,
            &snapshot.fields,
            &snapshot.days,
            &snapshot.history,
        ),
    )
    .ok()?;
    hash.update(display.0);
    Some(hash.finalize().into())
}

impl CandidateCache {
    fn state(&self) -> std::sync::MutexGuard<'_, Publication> {
        self.publication.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn clear(&self, home: &Path) -> bool {
        let mut state = self.state();
        state.epoch = state.epoch.wrapping_add(1);
        state.saved.clear();
        self.memory.clear();
        disk::clear(home)
    }

    pub fn preview(&self, home: &Path) -> Overview {
        let epoch = self.state().epoch;
        let scan = read_batch(&AtomicBool::new(false), |client| {
            preview(client, &disk::load(home, client)?)
        })
        .unwrap_or_default();
        if self.state().epoch == epoch {
            scan
        } else {
            Overview::default()
        }
    }

    pub fn read(
        &self,
        home: &Path,
        client: Client,
        cancel: &AtomicBool,
    ) -> Result<Snapshot, Error> {
        self.scan(home, client, cancel, &|_| {})
    }

    fn scan(
        &self,
        home: &Path,
        client: Client,
        cancel: &AtomicBool,
        finished: &(impl Fn(&Snapshot) + Sync),
    ) -> Result<Snapshot, Error> {
        check(cancel)?;
        if client == Client::AntigravityIde {
            return Err(Error::Invalid);
        }
        let source = client.settings().1;
        let epoch = self.state().epoch;
        let guard = disk::begin(home, client);
        if self.memory.current(source).is_none()
            && let Some(bytes) = disk::load(home, client)
            && let Some(saved) = decode(source, &bytes, cancel)
        {
            let mut state = self.state();
            check(cancel)?;
            if epoch != state.epoch {
                return Err(Error::Cancelled);
            }
            self.memory.seed(source, saved);
            // Avoid a full re-encode and rewrite on an unchanged restart.
            if let Some(key) = bytes.first_chunk::<32>() {
                state.saved.insert(source, *key);
            }
        }
        // Always walk the live directories, validate the open files, and
        // reconcile duplicates, parent links, counters and App timing anew.
        let snapshot = read_with_cache(home, client, cancel, &self.memory)?;
        check(cancel)?;
        finished(&snapshot);
        if let Some(guard) = guard
            && let Some(files) = self.memory.current(source)
            && let Some(key) = signature(&snapshot, &files)
            && (!guard.has_previous() || self.state().saved.get(&source) != Some(&key))
            && let Some(bytes) = encode(key, &snapshot, &files, cancel)
        {
            let mut state = self.state();
            check(cancel)?;
            if epoch != state.epoch {
                return Err(Error::Cancelled);
            }
            if disk::save_current(home, &guard, &bytes) {
                state.saved.insert(source, key);
            }
        }
        check(cancel)?;
        Ok(snapshot)
    }

    pub fn overview(
        &self,
        home: &Path,
        cancel: &AtomicBool,
        finished: impl Fn(&Snapshot) + Sync,
    ) -> Result<Overview, Error> {
        read_batch(cancel, |client| {
            self.scan(home, client, cancel, &finished).ok()
        })
    }
}

#[cfg(test)]
mod tests;
