//! The producer and the source under inspection have separate inodes. Keep
//! SQLite's live writer away from the source, even in a synthetic test: a
//! same-process close(2) could otherwise disturb its byte-range locks.
use super::with_timing_db;
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

const SESSION: &str = "00000000-0000-4000-8000-000000000001";

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
        fs::create_dir_all(&root).unwrap();
        loop {
            let dir = root.join(format!(
                "timing-db-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    let home = Self(dir);
                    fs::create_dir_all(home.folder()).unwrap();
                    return home;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create isolated SQLite fixture: {e}"),
            }
        }
    }

    fn folder(&self) -> PathBuf {
        self.0.join(".gemini/antigravity/conversations")
    }

    fn file(&self, suffix: &str) -> PathBuf {
        self.folder().join(format!("{SESSION}.db{suffix}"))
    }

    fn seed(&self, wal: bool) {
        let source = self.0.join("producer.db");
        let writer = Connection::open(&source).unwrap();
        writer
            .execute_batch(
                "PRAGMA page_size=1024;
             CREATE TABLE steps(idx INTEGER PRIMARY KEY, metadata BLOB);
             INSERT INTO steps VALUES(1,x'01');",
            )
            .unwrap();
        if wal {
            writer
                .execute_batch(
                    "PRAGMA journal_mode=WAL;
                 PRAGMA wal_autocheckpoint=0;
                 INSERT INTO steps VALUES(2,zeroblob(3000));
                 INSERT INTO steps VALUES(3,x'03');",
                )
                .unwrap();
            let sidecar = self.0.join("producer.db-wal");
            assert!(fs::metadata(&sidecar).unwrap().len() > 32 + 1024);
            fs::copy(sidecar, self.file("-wal")).unwrap();
        }
        // Copy while the producer connection is still open so SQLite cannot
        // checkpoint the new rows into the copied database at close.
        fs::copy(source, self.file("")).unwrap();
        drop(writer);
    }

    fn read(&self) -> Option<u32> {
        with_timing_db(&self.0, SESSION, &AtomicBool::new(false), count)
    }
}

fn count(db: &Connection) -> Option<u32> {
    db.query_row("SELECT count(*) FROM main.steps", [], |row| row.get(0))
        .ok()
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn main_only_never_creates_a_sidecar_or_mutates_the_input() {
    let home = Home::new();
    assert_eq!(home.read(), None);
    assert_eq!(fs::read_dir(home.folder()).unwrap().count(), 0);
    home.seed(false);
    let before = fs::read(home.file("")).unwrap();
    let result = with_timing_db(&home.0, SESSION, &AtomicBool::new(false), |db| {
        assert!(db.execute("DELETE FROM steps", []).is_err());
        let read_only: bool = db.query_row("PRAGMA query_only", [], |r| r.get(0)).unwrap();
        assert!(read_only);
        count(db)
    });
    assert_eq!(result, Some(1));
    assert_eq!(fs::read(home.file("")).unwrap(), before);
    assert_eq!(fs::read_dir(home.folder()).unwrap().count(), 1);
    fs::write(home.file("-journal"), []).unwrap();
    assert_eq!(home.read(), None);
}

#[test]
fn live_commits_overlay_main_pages_in_memory_without_creating_or_touching_shm() {
    let home = Home::new();
    home.seed(true);
    let image = fs::read(home.file("")).unwrap();
    let wal = fs::read(home.file("-wal")).unwrap();
    let held = home.0.join("held.wal");
    fs::rename(home.file("-wal"), &held).unwrap();
    assert_eq!(home.read(), Some(1));
    fs::rename(held, home.file("-wal")).unwrap();
    assert_eq!(home.read(), Some(3));
    assert!(!home.file("-shm").exists());
    fs::write(home.file("-shm"), b"synthetic untouched shared memory").unwrap();
    assert_eq!(home.read(), Some(3));
    assert_eq!(
        fs::read(home.file("-shm")).unwrap(),
        b"synthetic untouched shared memory"
    );
    assert_eq!(fs::read(home.file("")).unwrap(), image);
    assert_eq!(fs::read(home.file("-wal")).unwrap(), wal);
    assert_eq!(fs::read_dir(home.folder()).unwrap().count(), 3);
}

#[test]
fn partial_frames_bad_checksums_and_uncommitted_only_wal_fail_closed() {
    let home = Home::new();
    home.seed(true);
    let wal = fs::read(home.file("-wal")).unwrap();
    for len in [1, 31, 32, 32 + 24 + 1024, wal.len() - 1] {
        // The first transaction spans multiple pages. Its first frame is
        // correctly checksummed but cannot contain the commit marker.
        fs::write(home.file("-wal"), &wal[..len]).unwrap();
        assert_eq!(home.read(), None, "WAL truncation at {len}");
    }
    for offset in [0, 8, 24, 32 + 8, 32 + 16, wal.len() - 1] {
        let mut bad = wal.clone();
        bad[offset] ^= 0x01;
        fs::write(home.file("-wal"), bad).unwrap();
        assert_eq!(home.read(), None, "damaged WAL byte {offset}");
    }
}

#[test]
fn links_at_database_wal_or_directory_boundary_never_authorize_a_read() {
    for suffix in ["", "-wal"] {
        let home = Home::new();
        home.seed(true);
        let original = home.file(suffix);
        let displaced = home.0.join("not-a-source");
        fs::rename(&original, &displaced).unwrap();
        symlink(&displaced, &original).unwrap();
        assert_eq!(home.read(), None);
        fs::remove_file(&original).unwrap();
        fs::hard_link(displaced, original).unwrap();
        assert_eq!(home.read(), None);
    }
    let home = Home::new();
    home.seed(false);
    let moved = home.0.join("elsewhere");
    fs::rename(home.folder(), &moved).unwrap();
    symlink(&moved, home.folder()).unwrap();
    assert_eq!(home.read(), None);
}

#[test]
fn replacing_a_pin_or_adding_a_sidecar_during_a_query_discards_the_answer() {
    for suffix in ["", "-wal", "-journal"] {
        let home = Home::new();
        home.seed(suffix != "-journal");
        let result = with_timing_db(&home.0, SESSION, &AtomicBool::new(false), |db| {
            assert!(count(db).is_some());
            let path = home.file(suffix);
            if suffix == "-journal" {
                fs::write(path, []).unwrap();
            } else {
                let new = home.0.join("identical-bytes");
                fs::copy(&path, &new).unwrap();
                fs::rename(new, path).unwrap();
            }
            Some(1)
        });
        assert_eq!(result, None);
    }
    let home = Home::new();
    home.seed(false);
    let changed = with_timing_db(&home.0, SESSION, &AtomicBool::new(false), |db| {
        fs::write(home.file("-wal"), []).unwrap();
        count(db)
    });
    assert_eq!(changed, None);
}

#[test]
fn cancellation_before_or_during_query_never_publishes_results() {
    let home = Home::new();
    home.seed(true);
    let stop = AtomicBool::new(true);
    let result: Option<u32> = with_timing_db(&home.0, SESSION, &stop, |_| panic!("cancelled"));
    assert_eq!(result, None);
    stop.store(false, Ordering::Relaxed);
    let result = with_timing_db(&home.0, SESSION, &stop, |db| {
        assert_eq!(count(db), Some(3));
        stop.store(true, Ordering::Relaxed);
        Some(3)
    });
    assert_eq!(result, None);
    assert!(!home.file("-shm").exists());
}

#[test]
fn cached_projection_rechecks_database_wal_and_journal() {
    use super::project_timing;
    let home = Home::new();
    home.seed(true);
    let stop = AtomicBool::new(false);
    let prior = project_timing(&home.0, SESSION, &stop, None, count).unwrap();
    let hit = project_timing(&home.0, SESSION, &stop, Some(&prior), |_| {
        panic!("unchanged")
    })
    .unwrap();
    assert!(std::sync::Arc::ptr_eq(&prior, &hit));
    assert_eq!(hit.value, 3);
    fs::remove_file(home.file("-wal")).unwrap();
    let main = project_timing(&home.0, SESSION, &stop, Some(&hit), count).unwrap();
    assert_eq!(main.value, 1);
    fs::write(home.file("-journal"), []).unwrap();
    assert!(project_timing(&home.0, SESSION, &stop, Some(&main), count).is_none());
    fs::remove_file(home.file("-journal")).unwrap();
    fs::write(home.file(""), b"truncated").unwrap();
    assert!(project_timing(&home.0, SESSION, &stop, Some(&main), count).is_none());
}
