//! Optional, read-only timing metadata for a verified Antigravity App session.
//! Never give SQLite a personal pathname (even a read-only WAL connection can
//! update a shared-memory file). A private memory image lives for one query.
use super::{snapshot::unchanged, unix::open_home};
use crate::kimi::wire_file::unix::open_discovered;
use rusqlite::{Connection, ffi};
#[cfg(test)]
mod tests;
use std::{
    ffi::OsStr,
    fs::{File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const IMAGE_LIMIT: usize = 128 << 20;
const WAL_LIMIT: usize = 32 << 20;

struct Pinned {
    file: File,
    meta: Metadata,
}

fn pin(dir: &File, name: &str, limit: usize) -> Option<Option<Pinned>> {
    let file = match open_discovered(dir, OsStr::new(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(None),
        result => result.ok()?,
    };
    let meta = file.metadata().ok()?;
    // SAFETY: geteuid has no preconditions.
    if meta.uid() != unsafe { libc::geteuid() } || meta.len() > limit as u64 {
        return None;
    }
    Some(Some(Pinned { file, meta }))
}

fn bytes(pinned: &Pinned, stop: &AtomicBool) -> Option<Vec<u8>> {
    let mut buf = vec![0; pinned.meta.len() as usize];
    let mut file = &pinned.file;
    for chunk in buf.chunks_mut(64 * 1024) {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        file.read_exact(chunk).ok()?;
    }
    Some(buf)
}

fn word(data: &[u8], pos: usize) -> u32 {
    u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap())
}

// SQLite fileformat2, sections 4.1–4.4. A complete commit is required.
// Tail frames after a reset belong to the previous salt and are ignored.
fn overlay(image: &mut Vec<u8>, wal: &[u8], page: usize, stop: &AtomicBool) -> Option<()> {
    if wal.len() < 32
        || image[18..20] != [2, 2]
        || word(wal, 4) != 3_007_000
        || word(wal, 8) as usize != page
        || !(wal.len() - 32).is_multiple_of(24 + page)
    {
        return None;
    }
    let decode = match word(wal, 0) {
        0x377f0682 => u32::from_le_bytes,
        0x377f0683 => u32::from_be_bytes,
        _ => return None,
    };
    let mut sums = (0u32, 0u32);
    let update = |pair: &mut (u32, u32), data: &[u8]| {
        for chunk in data.chunks_exact(8) {
            pair.0 = pair
                .0
                .wrapping_add(decode(chunk[..4].try_into().unwrap()))
                .wrapping_add(pair.1);
            pair.1 = pair
                .1
                .wrapping_add(decode(chunk[4..].try_into().unwrap()))
                .wrapping_add(pair.0);
        }
    };
    update(&mut sums, &wal[..24]);
    if sums != (word(wal, 24), word(wal, 28)) {
        return None;
    }
    let mut commit = None;
    let frames = wal[32..].chunks_exact(24 + page);
    for (idx, frame) in frames.clone().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        if frame[8..16] != wal[16..24] {
            break;
        }
        let number = word(frame, 0) as usize;
        if number == 0 || number > IMAGE_LIMIT / page {
            return None;
        }
        update(&mut sums, &frame[..8]);
        update(&mut sums, &frame[24..]);
        if sums != (word(frame, 16), word(frame, 20)) {
            return None;
        }
        let size = word(frame, 4) as usize;
        if size > 0 {
            if size > IMAGE_LIMIT / page {
                return None;
            }
            commit = Some((idx + 1, size));
        }
    }
    let (count, size) = commit?;
    image.resize(size * page, 0);
    for frame in frames.take(count) {
        let number = word(frame, 0) as usize;
        if number <= size {
            image[(number - 1) * page..number * page].copy_from_slice(&frame[24..]);
        }
    }
    Some(())
}

fn memory_db(mut image: Vec<u8>, wal: &[u8], stop: &AtomicBool) -> Option<Connection> {
    if image.len() < 100
        || !image.starts_with(b"SQLite format 3\0")
        || !matches!(&image[18..20], [1, 1] | [2, 2])
    {
        return None;
    }
    let size = u16::from_be_bytes([image[16], image[17]]);
    let page = if size == 1 { 65536 } else { usize::from(size) };
    if page < 512 || !page.is_power_of_two() || !image.len().is_multiple_of(page) {
        return None;
    }
    if !wal.is_empty() {
        overlay(&mut image, wal, page, stop)?;
    }
    if image.len() != word(&image, 28) as usize * page
        || !image.starts_with(b"SQLite format 3\0")
        || u16::from_be_bytes([image[16], image[17]]) != size
    {
        return None;
    }
    // sqlite3_deserialize requires rollback-format bytes on the *copy*.
    image[18..20].fill(1);
    let db = Connection::open_in_memory().ok()?;
    let n = image.len() as i64;
    // SAFETY: SQLite owns this exact sqlite3_malloc64 allocation from the
    // deserialize call onwards, on failure as well as on close. No borrowed
    // buffers or connection handles escape. No other statement is live.
    unsafe {
        // System SQLite may predate deserialize. The crate's baseline
        // bindings omit this optional API, so resolve it on demand.
        type Deserialize = unsafe extern "C" fn(
            *mut ffi::sqlite3,
            *const libc::c_char,
            *mut u8,
            i64,
            i64,
            libc::c_uint,
        ) -> libc::c_int;
        const FREE_ON_CLOSE: libc::c_uint = 1;
        const READ_ONLY: libc::c_uint = 4;
        let ptr = libc::dlsym(libc::RTLD_DEFAULT, c"sqlite3_deserialize".as_ptr());
        if ptr.is_null() {
            return None;
        }
        let deserialize = std::mem::transmute::<*mut libc::c_void, Deserialize>(ptr);
        let data = ffi::sqlite3_malloc64(n as u64).cast::<u8>();
        if data.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(image.as_ptr(), data, image.len());
        let handle = db.handle();
        let code = deserialize(
            handle,
            c"main".as_ptr(),
            data,
            n,
            n,
            READ_ONLY | FREE_ON_CLOSE,
        );
        if code != ffi::SQLITE_OK {
            return None;
        }
        ffi::sqlite3_limit(handle, ffi::SQLITE_LIMIT_ATTACHED, 0);
        ffi::sqlite3_limit(handle, ffi::SQLITE_LIMIT_LENGTH, 16 << 20);
    }
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; PRAGMA query_only=ON;")
        .ok()?;
    Some(db)
}

// The caller binds this projection to one unchanged transcript. The DB and
// its optional WAL have independent lifetimes and must both be pinned anew.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Projected<T> {
    image: [u8; 32],
    wal: Option<[u8; 32]>,
    pub(crate) value: T,
}

#[cfg(test)]
fn with_timing_db<T>(
    home: &Path,
    session: &str,
    stop: &AtomicBool,
    f: impl FnOnce(&Connection) -> Option<T>,
) -> Option<T> {
    Arc::into_inner(project_timing(home, session, stop, None, f)?).map(|p| p.value)
}

pub(crate) fn project_timing<T>(
    home: &Path,
    session: &str,
    stop: &AtomicBool,
    prior: Option<&Arc<Projected<T>>>,
    f: impl FnOnce(&Connection) -> Option<T>,
) -> Option<Arc<Projected<T>>> {
    if stop.load(Ordering::Relaxed)
        || session.len() != 36
        || !session.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        return None;
    }
    let folder = home.join(".gemini/antigravity/conversations");
    let name = format!("{session}.db");
    let wal = format!("{name}-wal");
    let journal = format!("{name}-journal");
    let open = || {
        let dir = open_home(&folder).ok()?;
        if pin(&dir, &journal, 0)?.is_some() {
            return None;
        }
        Some((pin(&dir, &name, IMAGE_LIMIT)??, pin(&dir, &wal, WAL_LIMIT)?))
    };
    // The on-disk representation retains no SQLite file or pathname.
    // Match exactly the fields used for the second pin below.
    fn stamp(pin: &Pinned) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let m = &pin.meta;
        let mut hash = Sha256::new();
        for n in [
            m.dev(),
            m.ino(),
            m.size(),
            m.nlink(),
            m.mtime() as u64,
            m.mtime_nsec() as u64,
            m.ctime() as u64,
            m.ctime_nsec() as u64,
        ] {
            hash.update(n.to_le_bytes());
        }
        hash.finalize().into()
    }
    let (source, log) = open()?;
    let image_stamp = stamp(&source);
    let wal_stamp = log.as_ref().map(stamp);
    let matches = |image: &Metadata, wal: Option<&Metadata>| {
        let same = match (&log, wal) {
            (Some(a), Some(b)) => unchanged(&a.meta, b),
            (None, None) => true,
            _ => false,
        };
        same && unchanged(&source.meta, image) && !stop.load(Ordering::Relaxed)
    };
    let stable = || {
        let (latest, other) = open()?;
        matches(&latest.meta, other.as_ref().map(|f| &f.meta)).then_some(())
    };
    if let Some(cached) = prior.filter(|p| p.image == image_stamp && p.wal == wal_stamp) {
        stable()?;
        return Some(Arc::clone(cached));
    }
    let image = bytes(&source, stop)?;
    let wal = match &log {
        Some(file) => bytes(file, stop)?,
        None => vec![],
    };
    stable()?;
    let db = memory_db(image, &wal, stop)?;
    let result = f(&db)?;
    stable()?;
    Some(Arc::new(Projected {
        image: image_stamp,
        wal: wal_stamp,
        value: result,
    }))
}
