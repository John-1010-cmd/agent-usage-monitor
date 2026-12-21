#![cfg(unix)]

//! These are deliberately invented response fixtures. They are not a claim
//! about what a particular version of either Google client writes to disk.
use agent_usage_monitor::{
    antigravity::{Binding, Input, sync_file},
    ledger::Ledger,
    preview::{files, plan_import},
    sync::{Failure, Outcome, SelectedFile, Source},
};
use std::{
    fs::{self, DirBuilder},
    io::ErrorKind,
    ops::ControlFlow,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const APP: Source = Source::AntigravityApp;
const IDE: Source = Source::AntigravityIde;
const A: &str = "app/transcript.jsonl";
const B: &str = "ide/transcript.jsonl";
const C: &str = "replay/transcript.jsonl";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "ag-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create synthetic input directory: {e}"),
            }
        }
    }

    fn put(&self, name: &str, data: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn db(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }

    fn input<'a>(&'a self, file: &'a str, source: Source, stream: &'a str) -> Input<'a> {
        Input {
            root: &self.0,
            relative_jsonl: Path::new(file),
            source,
            stream,
        }
    }

    fn select<'a>(&'a self, path: &'a str, source: Source, stream: &'a str) -> SelectedFile<'a> {
        SelectedFile::antigravity(self.input(path, source, stream), |_| Some(proof("r1")))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn proof(key: &str) -> Binding {
    Binding {
        conversation_id: "session-a".into(),
        response_id: key.into(),
    }
}

fn fixture() -> String {
    serde_json::json!({
        "type":"aum.antigravity.response.v1",
        "source":"antigravity_app", "conversationId":"session-a", "responseId":"r1",
        "timestamp":"2026-12-18T12:00:00Z", "modelName":"example-model",
        "usage":{"totalInput":15, "cacheRead":3, "cacheWrite":0, "newInput":12, "output":7},
        "content":"NEVER_COPY_TRANSCRIPT_TEXT", "toolArguments":{"key":"NEVER_COPY_ARGUMENTS"}
    })
    .to_string()
        + "\n"
}

#[test]
fn generic_batches_cannot_forge_transcript_checkpoints_or_sync_watermarks() {
    use agent_usage_monitor::ledger::{Batch, Error, IngestChange};
    let root = Scratch::new();
    let db = root.db();
    let key = "@ag-v1:1:s:bad";
    for (source, name, path) in [(APP, "antigravity_app", A), (IDE, "antigravity_ide", B)] {
        root.put(path, &fixture().replace("antigravity_app", name));
        let input = root.input(path, source, "s");
        let done = sync_file(&db, input, |_| Some(proof("r1"))).unwrap();
        let revision = db.source_revision(name).unwrap();
        let commit = |key: &str| {
            db.commit(Batch {
                source: name,
                stream: "other",
                from: 0,
                through: 1,
                events: &[],
                states: &[
                    IngestChange::ExpectSourceRevision(revision),
                    IngestChange::SetBaseline {
                        key: key.into(),
                        cumulative_output: 0,
                    },
                ],
            })
        };
        assert!(matches!(commit(key), Err(Error::PreviewConflict)));
        assert_eq!(db.baseline(name, key).unwrap(), None);
        assert_eq!(db.source_revision(name).unwrap(), revision);
        assert_eq!(db.cursor(name, "other").unwrap(), 0);
        assert_eq!(db.cursor(name, "s").unwrap(), done.through);
        assert_eq!(sync_file(&db, input, |_| None).unwrap().complete_lines, 0);
        commit("ordinary").unwrap();
        assert_eq!(db.baseline(name, "ordinary").unwrap(), Some(0));
        let result = db.commit(Batch {
            source: "@sync-success-ms",
            stream: name,
            from: 0,
            through: 1,
            events: &[],
            states: &[],
        });
        assert!(matches!(result, Err(Error::PreviewConflict)));
        assert_eq!(db.last_sync_success_ms(source).unwrap(), None);
    }
    // Only Antigravity uses this key namespace in its v6 baselines.
    db.commit(Batch {
        source: "codex",
        stream: "s",
        from: 0,
        through: 1,
        events: &[],
        states: &[
            IngestChange::ExpectSourceRevision(0),
            IngestChange::SetBaseline {
                key: key.into(),
                cumulative_output: 7,
            },
        ],
    })
    .unwrap();
    assert_eq!(db.baseline("codex", key).unwrap(), Some(7));
}

#[test]
fn scoped_identity_and_cross_file_replay_share_the_frozen_preview() {
    let root = Scratch::new();
    root.put(A, &fixture());
    root.put(B, &fixture().replace("antigravity_app", "antigravity_ide"));
    root.put(C, &fixture());
    let db = root.db();
    let select = || {
        vec![
            root.select(A, APP, "active"),
            root.select(B, IDE, "active"),
            root.select(C, APP, "copy"),
        ]
    };
    let preview = files(&db, select()).unwrap();
    assert_eq!(preview.changes().len(), 2);
    assert_eq!(preview.totals(APP).unwrap().added.known_tokens, Some(22));
    assert_eq!(preview.totals(IDE).unwrap().added.records, 1);
    assert!(db.get("antigravity_app", "r1").unwrap().is_none());
    preview.confirm().unwrap();
    drop(db);
    let db = root.db();
    for source in ["antigravity_app", "antigravity_ide"] {
        let row = db.get(source, "r1").unwrap().unwrap();
        assert_eq!(row.session.as_deref(), Some("session-a"));
        assert_eq!(row.raw_model.as_deref(), Some("example-model"));
        assert_eq!(row.tokens.cache_write, Some(0));
        assert_eq!(row.tokens.output, Some(7));
        assert!(row.occurred_at_ms.is_some());
        assert!(db.cursor(source, "active").unwrap() > 0);
    }
    assert!(files(&db, select()).unwrap().changes().is_empty());
    drop(db);
    let bytes = fs::read(root.0.join("usage.sqlite3")).unwrap();
    assert!(
        !bytes
            .windows(b"NEVER_COPY".len())
            .any(|s| s == b"NEVER_COPY")
    );
}

#[test]
fn incomplete_buckets_are_unknown_and_only_compatible_refinements_replace_them() {
    let root = Scratch::new();
    let db = root.db();
    let partial = serde_json::json!({
        "type":"aum.antigravity.response.v1","source":"antigravity_app",
        "conversationId":"session-a","responseId":"r1","usage":{"output":7}
    })
    .to_string()
        + "\n";
    root.put(A, &partial);
    let initial = files(&db, vec![root.select(A, APP, "s")]).unwrap();
    initial.confirm().unwrap();
    let row = db.get("antigravity_app", "r1").unwrap().unwrap();
    assert!(row.tokens.new_input.is_none() && row.tokens.cache_write.is_none());
    assert!(row.occurred_at_ms.is_none() && row.charge.is_none());
    root.put(C, &fixture());
    let full = files(&db, vec![root.select(C, APP, "full")]).unwrap();
    assert_eq!(
        full.totals(APP).unwrap().corrected_after.known_tokens,
        Some(22)
    );
    full.confirm().unwrap();
    let corrected = db.get("antigravity_app", "r1").unwrap().unwrap();
    assert_eq!(corrected.first_ingest_seq, row.first_ingest_seq);
    assert_eq!(corrected.revision, 2);
    assert_eq!(db.historical_revision().unwrap(), 1);
    root.put(C, &format!("{}{}", fixture(), partial));
    let weaker = files(&db, vec![root.select(C, APP, "full")]).unwrap();
    assert!(weaker.changes().is_empty());
    weaker.confirm().unwrap();
    let seen = db.cursor("antigravity_app", "full").unwrap();
    let wrong = fixture().replace("\"output\":7", "\"output\":8");
    root.put(C, &format!("{}{}{}", fixture(), partial, wrong));
    assert_eq!(
        files(&db, vec![root.select(C, APP, "full")]).err(),
        Some(Failure::BatchRejected)
    );
    assert_eq!(db.cursor("antigravity_app", "full").unwrap(), seen);
    assert_eq!(db.get("antigravity_app", "r1").unwrap().unwrap(), corrected);
}

#[test]
fn reject_unmapped_cumulative_malformed_misbound_or_unproven_input() {
    let root = Scratch::new();
    let db = root.db();
    for text in [
        fixture().replace("aum.antigravity.response.v1", "usage"),
        fixture().replace("antigravity_app", "antigravity_ide"),
        fixture().replace("session-a", "session-b"),
        fixture().replace("\"r1\"", "\"r2\""),
        fixture().replace("\"output\":7", "\"output\":7,\"scope\":\"cumulative\""),
        fixture().replace("\"output\":7", "\"output\":7,\"output\":8"),
        fixture().replace("\"output\":7", "\"output\":-7"),
        fixture().replace("\"output\":7", "\"output\":18446744073709551615"),
        fixture().replace("\"cacheWrite\":0", "\"cacheWrite\":null"),
        fixture().replace("\"cacheRead\":3", "\"cacheRead\":16"),
        fixture().replace("2026-12-18T12:00:00Z", "yesterday"),
        fixture().replace("example-model", "a model containing private text"),
        "[1,2,3]\n".into(),
        format!("{}\n", "x".repeat(256 * 1024 + 1)),
    ] {
        root.put(A, &format!("{}{text}", fixture()));
        assert_eq!(
            files(&db, vec![root.select(A, APP, "s")]).err(),
            Some(Failure::RecordRejected {
                offset: fixture().len() as u64
            })
        );
    }
    root.put(A, &fixture());
    let missing = SelectedFile::antigravity(root.input(A, APP, "s"), |_| None);
    assert_eq!(
        files(&db, vec![missing]).err(),
        Some(Failure::RecordRejected { offset: 0 })
    );
    let wrong = "brain/session-b/.system_generated/logs/transcript.jsonl";
    root.put(wrong, &fixture());
    assert_eq!(
        files(&db, vec![root.select(wrong, APP, "s")]).err(),
        Some(Failure::RecordRejected { offset: 0 })
    );
    assert_eq!(db.cursor("antigravity_app", "s").unwrap(), 0);
    assert_eq!(db.source_revision("antigravity_app").unwrap(), 0);
}

#[test]
fn direct_ingest_rolls_back_only_the_conflicting_batch_and_retries_from_the_last_cursor() {
    let root = Scratch::new();
    let first = fixture().repeat(256);
    let next = fixture().replace("\"r1\"", "\"r2\"");
    let conflict = fixture().replace("\"output\":7", "\"output\":8");
    root.put(A, &format!("{first}{next}{conflict}"));
    let db = root.db();
    let input = root.input(A, APP, "s");
    let initial = sync_file(&db, input, |_| Some(proof("r1"))).unwrap();
    assert_eq!(initial.complete_lines, 256);
    let offset = first.len() as u64;
    assert_eq!(initial.through, offset);
    let binding = |at| Some(proof(if at == offset { "r2" } else { "r1" }));
    assert!(sync_file(&db, input, binding).is_err());
    assert!(db.get("antigravity_app", "r2").unwrap().is_none());
    assert_eq!(db.cursor("antigravity_app", "s").unwrap(), offset);
    assert_eq!(db.source_revision("antigravity_app").unwrap(), 1);
    drop(db);
    root.put(A, &format!("{first}{next}{}", fixture()));
    let db = root.db();
    let retry = sync_file(&db, input, binding).unwrap();
    assert_eq!((retry.from, retry.complete_lines), (offset, 2));
    assert!(db.get("antigravity_app", "r2").unwrap().is_some());
    assert_eq!(db.source_revision("antigravity_app").unwrap(), 2);
    assert_eq!(sync_file(&db, input, |_| None).unwrap().complete_lines, 0);
    assert_eq!(db.historical_revision().unwrap(), 0);
}

#[test]
fn moving_a_completed_transcript_to_another_conversation_is_not_a_valid_resume() {
    let root = Scratch::new();
    let first = "brain/session-a/.system_generated/logs/transcript.jsonl";
    let moved = "brain/session-b/.system_generated/logs/transcript.jsonl";
    root.put(first, &fixture());
    let db = root.db();
    files(&db, vec![root.select(first, APP, "same")])
        .unwrap()
        .confirm()
        .unwrap();
    fs::create_dir_all(root.0.join(moved).parent().unwrap()).unwrap();
    fs::rename(root.0.join(first), root.0.join(moved)).unwrap();
    assert_eq!(
        files(&db, vec![root.select(moved, APP, "same")]).err(),
        Some(Failure::InvalidSelection)
    );
    assert_eq!(db.source_revision("antigravity_app").unwrap(), 1);
}

#[test]
fn multi_batch_resume_handles_partial_tail_and_detects_prefix_rewrites() {
    let root = Scratch::new();
    let db = root.db();
    let first = fixture().repeat(257);
    let next = fixture().replace("\"r1\"", "\"r2\"");
    root.put(A, &format!("{}{}", first, next.trim_end()));
    let mut offsets = vec![];
    let preview = plan_import(&db, vec![root.select(A, APP, "s")], |_, p| {
        offsets.push(p.complete_lines);
        ControlFlow::Continue(())
    })
    .unwrap();
    assert_eq!(offsets, [256, 257]);
    assert_eq!(
        preview.confirm().unwrap()[0].1.outcome,
        Outcome::AwaitingLine
    );
    assert_eq!(
        db.cursor("antigravity_app", "s").unwrap(),
        first.len() as u64
    );
    drop(db);
    let db = root.db();
    root.put(A, &format!("{first}{next}"));
    let read = SelectedFile::antigravity(root.input(A, APP, "s"), |at| {
        assert_eq!(at, first.len() as u64);
        Some(proof("r2"))
    });
    let plan = files(&db, vec![read]).unwrap();
    assert_eq!(plan.changes().len(), 1);
    root.put(A, &format!("{}{next}", first.replacen("model", "other", 1)));
    assert_eq!(plan.confirm(), Err(Failure::FileChanged));
    assert_eq!(
        files(&db, vec![root.select(A, APP, "s")]).err(),
        Some(Failure::FileChanged)
    );
    assert!(db.get("antigravity_app", "r2").unwrap().is_none());
}
