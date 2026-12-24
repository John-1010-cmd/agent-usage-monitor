#![cfg(any(target_os = "macos", target_os = "linux"))]

//! Synthetic planner messages and optional generation metadata, exercised
//! through the same pinned foreground reader as the native window.
use agent_usage_monitor::{
    discovery::snapshot::{Client, read_history},
    usage_breakdown::Bucket,
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

const SESSION: &str = "00000000-0000-4000-8000-000000000009";
const TRAJECTORY: &str = "private-trajectory";
const REQUEST: &[u8] = b"private-request";
const START: u64 = 1_735_689_600;

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn var(mut n: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    while n >= 128 {
        bytes.push((n & 127) as u8 | 128);
        n >>= 7;
    }
    bytes.push(n as u8);
    bytes
}
fn int(k: u64, v: u64) -> Vec<u8> {
    [var(k << 3), var(v)].concat()
}
fn blob(k: u64, v: &[u8]) -> Vec<u8> {
    [var((k << 3) | 2), var(v.len() as u64), v.to_vec()].concat()
}
fn time(k: u64, ms: u64) -> Vec<u8> {
    blob(
        k,
        &[int(1, ms / 1000), int(2, (ms % 1000) * 1_000_000)].concat(),
    )
}
fn meter(output: u64) -> Vec<u8> {
    [
        int(1, 73),
        int(2, 19),
        int(3, output),
        int(5, 90),
        blob(7, REQUEST),
        blob(11, REQUEST),
        blob(12, REQUEST),
    ]
    .concat()
}
fn metadata(idx: u64, ms: u64) -> Vec<u8> {
    metadata_for(idx, ms, 0)
}
fn metadata_for(idx: u64, ms: u64, generation: u64) -> Vec<u8> {
    let start = START * 1000 + 456;
    let end = start + 1250 + ms;
    // A generation at index zero omits field 3 of the reference.
    let link = [
        blob(1, TRAJECTORY.as_bytes()),
        int(2, idx),
        if generation == 0 {
            Vec::new()
        } else {
            int(3, generation)
        },
        blob(4, SESSION.as_bytes()),
    ]
    .concat();
    [
        time(1, start),
        time(6, start + 1250),
        time(7, end),
        time(8, end),
        blob(9, &meter(600)),
        blob(20, &link),
        time(32, end),
        blob(35, REQUEST),
    ]
    .concat()
}
fn generation(ms: u64, model: &str, output: u64) -> Vec<u8> {
    let fields = [
        blob(2, b"private-prompt"),
        int(3, 73),
        blob(4, &meter(output)),
        time(11, 1250),
        time(12, ms),
        blob(19, model.as_bytes()),
    ]
    .concat();
    [blob(1, &fields), blob(2, b"private-answer")].concat()
}

impl Home {
    fn app(ms: u64) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let h = loop {
            let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "planner-timing-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => break Home(root),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("private home: {e}"),
            }
        };
        h.transcript(&[9, 9], None);
        fs::create_dir_all(h.db().parent().unwrap()).unwrap();
        let conn = Connection::open(h.db()).unwrap();
        conn.execute_batch("CREATE TABLE trajectory_meta(trajectory_id TEXT PRIMARY KEY, cascade_id TEXT);
            CREATE TABLE steps(idx INTEGER PRIMARY KEY,step_type INTEGER,status INTEGER,metadata BLOB);
            CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY,data BLOB);").unwrap();
        conn.execute(
            "INSERT INTO trajectory_meta VALUES (?1, ?2)",
            params![TRAJECTORY, SESSION],
        )
        .unwrap();
        conn.execute("INSERT INTO steps VALUES (9,15,3,?1)", [metadata(9, ms)])
            .unwrap();
        conn.execute(
            "INSERT INTO gen_metadata VALUES (0,?1)",
            [generation(ms, "gemini-4-neon", 600)],
        )
        .unwrap();
        h
    }
    fn transcript(&self, indices: &[u64], direct: Option<u64>) {
        self.transcript_for(indices, direct, "gemini-4-neon-xhigh");
    }
    fn transcript_for(&self, indices: &[u64], direct: Option<u64>, model: &str) {
        let folder = self
            .0
            .join(".gemini/antigravity/brain")
            .join(SESSION)
            .join(".system_generated/logs");
        fs::create_dir_all(&folder).unwrap();
        let lines = indices
            .iter()
            .map(|idx| {
                let step = json!({
                    "type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","step_index":idx,
                    "created_at":"2025-01-01T00:00:00Z","input_tokens":19,"cache_read_tokens":90,
                    "output_tokens":600,"model":model,"generation_duration_ms":direct
                });
                format!("{step}\n")
            })
            .collect::<String>();
        fs::write(folder.join("transcript.jsonl"), lines).unwrap();
    }
    fn db(&self) -> PathBuf {
        self.0
            .join(".gemini/antigravity/conversations")
            .join(format!("{SESSION}.db"))
    }
    fn bucket(&self) -> Bucket {
        let snap = read_history(&self.0, Client::AntigravityApp, &AtomicBool::new(false)).unwrap();
        let text = serde_json::to_string(&snap).unwrap();
        assert!(!text.contains(SESSION) && !text.contains("private-"));
        let mut history = snap.history.unwrap();
        assert_eq!(history.breakdown.len(), 1);
        history.breakdown.pop().unwrap()
    }
}

#[test]
fn real_step_projection_reads_both_clocks_once_without_creating_sidecars() {
    let h = Home::app(4000);
    let before = fs::read(h.db()).unwrap();
    let row = h.bucket();
    assert_eq!((row.records, row.timed, row.first_count), (1, 1, 1));
    assert_eq!(row.first_ms.as_deref(), Some("1250"));
    assert_eq!(row.peak_tenths.as_deref(), Some("1500"));
    assert_eq!(row.timed_output.as_deref(), Some("600"));
    assert_eq!(row.generation_ms.as_deref(), Some("4000"));
    assert_eq!(fs::read(h.db()).unwrap(), before);
    assert_eq!(fs::read_dir(h.db().parent().unwrap()).unwrap().count(), 1);
    h.transcript(&[9], Some(8000));
    let conflict = h.bucket();
    assert_eq!((conflict.timed, conflict.first_count), (0, 1));
}

#[test]
fn helium_planner_alias_pairs_only_with_its_versioned_generation() {
    let h = Home::app(4000);
    h.transcript_for(&[9, 9], None, "gemini-helium-xhigh");
    let mismatch = h.bucket();
    assert_eq!(
        (mismatch.records, mismatch.timed, mismatch.first_count),
        (1, 0, 0)
    );
    Connection::open(h.db())
        .unwrap()
        .execute(
            "UPDATE gen_metadata SET data=?1",
            [generation(4000, "gemini-4-helium", 600)],
        )
        .unwrap();
    let row = h.bucket();
    assert_eq!(row.model.as_deref(), Some("gemini-4-helium-xhigh"));
    assert_eq!((row.records, row.timed, row.first_count), (1, 1, 1));
    assert_eq!(row.fields[2].sum.as_deref(), Some("600"));
}

#[test]
fn opus_generation_must_match_the_exact_planner_level() {
    let h = Home::app(4000);
    for model in ["claude-opus-5-5-high", "claude-opus-5-5-medium"] {
        h.transcript_for(&[9], None, model);
        // The previous generation belongs to Neon or the other Opus level.
        let mismatch = h.bucket();
        assert_eq!(mismatch.model.as_deref(), Some(model));
        assert_eq!((mismatch.timed, mismatch.first_count), (0, 0));
        Connection::open(h.db())
            .unwrap()
            .execute(
                "UPDATE gen_metadata SET data=?1",
                [generation(4000, model, 600)],
            )
            .unwrap();
        let row = h.bucket();
        assert_eq!(row.model.as_deref(), Some(model));
        assert_eq!((row.records, row.timed, row.first_count), (1, 1, 1));
        assert_eq!(row.peak_tenths.as_deref(), Some("1500"));
    }
}

#[test]
fn brief_stream_keeps_first_token_and_volume_but_cannot_set_peak() {
    let row = Home::app(2999).bucket();
    assert_eq!((row.timed, row.skipped_timing, row.first_count), (0, 1, 1));
    assert_eq!(row.peak_tenths, None);
    assert_eq!(row.fields[2].sum.as_deref(), Some("600"));
    assert_eq!(Home::app(3000).bucket().timed, 1);
}

#[test]
fn invalid_or_disagreeing_generation_cannot_supply_timing_or_remove_usage() {
    let h = Home::app(4000);
    let mut duplicate = generation(4000, "gemini-4-neon", 600);
    duplicate.extend(blob(1, b"duplicate"));
    for data in [
        generation(4000, "gemini-4-carbon", 600),
        generation(4000, "gemini-4-neon", 601),
        generation(5000, "gemini-4-neon", 600),
        duplicate,
        vec![0x80; 32],
        vec![10, 0xff, 0x7f, 1],
    ] {
        Connection::open(h.db())
            .unwrap()
            .execute("UPDATE gen_metadata SET data=?1", [data])
            .unwrap();
        let row = h.bucket();
        assert_eq!((row.records, row.timed, row.first_count), (1, 0, 0));
        assert_eq!(row.fields[2].sum.as_deref(), Some("600"));
    }
}

#[test]
fn identity_collision_or_wrong_database_is_never_attributed() {
    let h = Home::app(5000);
    h.transcript(&[9, 10], None);
    Connection::open(h.db())
        .unwrap()
        .execute(
            "INSERT INTO steps VALUES (10,15,3,?1)",
            [metadata(10, 5000)],
        )
        .unwrap();
    let row = h.bucket();
    assert_eq!((row.records, row.timed, row.first_count), (2, 0, 0));
    Connection::open(h.db())
        .unwrap()
        .execute_batch(
            "DELETE FROM steps WHERE idx=10;
       UPDATE trajectory_meta SET cascade_id='private-other';",
        )
        .unwrap();
    let row = h.bucket();
    assert_eq!((row.records, row.timed, row.first_count), (2, 0, 0));
}

#[test]
fn oversized_metadata_only_withholds_its_own_timing() {
    let h = Home::app(5000);
    h.transcript(&[9, 10, 11], None);
    let db = Connection::open(h.db()).unwrap();
    db.execute(
        "INSERT INTO steps VALUES (10,15,3,?1)",
        [metadata_for(10, 5000, 1)],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO gen_metadata VALUES(1,zeroblob(16777217));
                      INSERT INTO steps VALUES(11,15,3,zeroblob(16777217));",
    )
    .unwrap();
    drop(db);
    let row = h.bucket();
    assert_eq!((row.records, row.timed, row.first_count), (3, 1, 1));
    assert_eq!(row.fields[2].sum.as_deref(), Some("1800"));
    assert_eq!(row.timed_output.as_deref(), Some("600"));
    assert_eq!(row.generation_ms.as_deref(), Some("5000"));
}
