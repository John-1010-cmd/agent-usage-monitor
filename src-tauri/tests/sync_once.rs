#![cfg(unix)]

#[path = "sync_once/discovery.rs"]
mod discovery;
#[path = "sync_once/effects.rs"]
mod effects;
#[path = "sync_once/import.rs"]
mod import;
#[path = "sync_once/import_batch.rs"]
mod import_batch;
#[path = "sync_once/multi_preview.rs"]
mod multi_preview;
#[path = "sync_once/preview.rs"]
mod preview;
#[path = "sync_once/recent.rs"]
mod recent;
#[path = "sync_once/review.rs"]
mod review;
#[path = "sync_once/scan.rs"]
mod scan;
#[path = "sync_once/success.rs"]
mod success;
#[path = "sync_once/unmapped.rs"]
mod unmapped;

use agent_usage_monitor::{
    claude, codex, kimi,
    ledger::Ledger,
    sync::{Failure, Outcome, SelectedFile, Status, sync_once},
};
use std::{
    fs::{self, DirBuilder},
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const WIRE: &str = include_str!("fixtures/ac1-01/wire.jsonl");
const ROLLOUT: &str = include_str!("fixtures/ac1-01/rollout.jsonl");
const MESSAGES: &str = include_str!("fixtures/claude/snapshots.jsonl");

struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "sync-once-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create sync fixture: {e}"),
            }
        }
    }
    fn ledger(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }
    fn put(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn kimi<'a>(&'a self, path: &'a str, stream: &'a str) -> SelectedFile<'a> {
        SelectedFile::kimi(
            kimi::WireInput {
                sessions_root: &self.0,
                relative_wire: Path::new(path),
                stream,
            },
            |_, kind| {
                assert_eq!(kind, kimi::Kind::StepEnd);
                Some(kimi::Binding::Independent(kimi::Identity {
                    key: "one-kimi".into(),
                    session: "synthetic".into(),
                    agent: None,
                    parent_agent: None,
                }))
            },
        )
    }
    fn codex<'a>(&'a self, path: &'a str, stream: &'a str) -> SelectedFile<'a> {
        SelectedFile::codex(
            codex::Input {
                root: &self.0,
                relative_jsonl: Path::new(path),
                stream,
            },
            |_| Some(codex::Binding::Response),
        )
    }
    fn claude<'a>(&'a self, path: &'a str, stream: &'a str) -> SelectedFile<'a> {
        SelectedFile::claude(
            claude::Input {
                root: &self.0,
                relative_jsonl: Path::new(path),
                stream,
            },
            |_| {
                Some(claude::Evidence::Snapshot {
                    stamp: claude::Stamp {
                        stage: claude::Stage::Terminal,
                        revision: 1,
                    },
                    association: None,
                })
            },
        )
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn row(text: &str, n: usize) -> &str {
    text.split_inclusive('\n').nth(n - 1).unwrap()
}
fn codex_pair() -> String {
    [row(ROLLOUT, 1), row(ROLLOUT, 3)].concat()
}

#[test]
fn a_missing_selected_source_does_not_block_another_and_can_be_retried_after_reopen() {
    let run = Run::new();
    let raw = codex_pair();
    run.put("chosen.jsonl", &raw);
    run.put("unselected.jsonl", row(MESSAGES, 4));
    let stream = "private-project-key";
    let mut files = [
        run.kimi("private-project/wire.jsonl", stream),
        run.codex("chosen.jsonl", stream),
    ];
    let first = sync_once(&run.ledger(), &mut files);
    assert_eq!(first.kimi.status(), Status::Failed);
    assert_eq!(
        first.kimi.files[0].outcome,
        Outcome::Failed(Failure::NotFound)
    );
    assert_eq!(first.kimi.files[0].index, 0);
    assert_eq!(first.codex.status(), Status::ReadThrough);
    assert_eq!(first.codex.files[0].index, 1);
    assert_eq!(first.codex.confirmed_lines(), 2);
    assert_eq!(first.codex.confirmed_bytes(), raw.len() as u128);
    assert_eq!(first.claude.status(), Status::NotSelected);
    assert!(!format!("{first:?}").contains("private-project"));
    let db = run.ledger();
    assert_eq!(db.cursor("kimi", stream).unwrap(), 0);
    assert_eq!(db.source_revision("claude").unwrap(), 0);
    let booked = db.get("codex", "synthetic-response-c").unwrap().unwrap();
    assert_eq!(booked.tokens.output, Some(90));
    drop(db);
    run.put("private-project/wire.jsonl", row(WIRE, 2));
    let retry = sync_once(&run.ledger(), &mut files);
    assert_eq!(retry.kimi.status(), Status::ReadThrough);
    assert_eq!(retry.kimi.confirmed_lines(), 1);
    assert_eq!(
        (retry.codex.confirmed_lines(), retry.codex.confirmed_bytes()),
        (0, 0)
    );
    let db = run.ledger();
    assert_eq!(
        db.get("codex", "synthetic-response-c").unwrap(),
        Some(booked)
    );
    assert_eq!(
        db.get("kimi", "one-kimi").unwrap().unwrap().tokens.output,
        Some(120)
    );
    assert_eq!(db.events_between(i64::MIN, i64::MAX).unwrap().len(), 2);
}

#[test]
fn an_unreadable_file_does_not_hide_a_sibling_or_a_different_source() {
    use std::os::unix::fs::PermissionsExt;
    let run = Run::new();
    run.put("denied.jsonl", row(MESSAGES, 2));
    run.put("sibling.jsonl", row(MESSAGES, 4));
    run.put("chosen.jsonl", &codex_pair());
    let path = run.0.join("denied.jsonl");
    let permissions = fs::metadata(&path).unwrap().permissions();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    // Privileged test users can bypass mode bits. A directory is also not a readable log.
    let denied = match fs::File::open(&path) {
        Err(e) if e.kind() == ErrorKind::PermissionDenied => Failure::PermissionDenied,
        Ok(_) => {
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
            Failure::InvalidSelection
        }
        Err(e) => panic!("prepare unreadable fixture: {e}"),
    };
    let mut files = [
        run.claude("denied.jsonl", "blocked"),
        run.claude("sibling.jsonl", "other"),
        run.codex("chosen.jsonl", "third"),
    ];
    let report = sync_once(&run.ledger(), &mut files);
    assert_eq!(report.claude.status(), Status::Incomplete);
    assert_eq!(report.claude.files[0].outcome, Outcome::Failed(denied));
    assert_eq!(report.claude.files[1].outcome, Outcome::ReadThrough);
    assert_eq!(report.claude.confirmed_lines(), 1);
    assert_eq!(report.codex.status(), Status::ReadThrough);
    let db = run.ledger();
    assert_eq!(db.cursor("claude", "blocked").unwrap(), 0);
    assert_eq!(db.events_between(i64::MIN, i64::MAX).unwrap().len(), 2);
    drop(db);
    if denied == Failure::InvalidSelection {
        fs::remove_dir(&path).unwrap();
        run.put("denied.jsonl", row(MESSAGES, 2));
    }
    fs::set_permissions(&path, permissions).unwrap();
    let retry = sync_once(&run.ledger(), &mut files);
    assert_eq!(retry.claude.status(), Status::ReadThrough);
    assert_eq!(retry.claude.confirmed_lines(), 1);
    assert_eq!(retry.codex.confirmed_lines(), 0);
    assert_eq!(
        run.ledger()
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn a_large_file_yields_to_siblings_and_does_not_chase_appends_beyond_its_first_horizon() {
    use std::io::Write;
    let run = Run::new();
    let step = row(WIRE, 2);
    let prefix = format!("{step}{}", "{\"type\":\"step.start\"}\n".repeat(255));
    let initial = format!("{prefix}{step}");
    run.put("wire.jsonl", &initial);
    run.put("cache.jsonl", row(MESSAGES, 4));
    let file = SelectedFile::kimi(
        kimi::WireInput {
            sessions_root: &run.0,
            relative_wire: Path::new("wire.jsonl"),
            stream: "big",
        },
        |at, kind| {
            assert_eq!(kind, kimi::Kind::StepEnd);
            let key = if at == 0 {
                fs::OpenOptions::new()
                    .append(true)
                    .open(run.0.join("wire.jsonl"))
                    .unwrap()
                    .write_all(step.as_bytes())
                    .unwrap();
                "a"
            } else if at == prefix.len() as u64 {
                assert!(
                    run.ledger()
                        .get("claude", "msg_fixture_cache")
                        .unwrap()
                        .is_some(),
                    "each selected file gets a batch before another file is drained"
                );
                "b"
            } else {
                assert_eq!(at, initial.len() as u64);
                "c"
            };
            Some(kimi::Binding::Independent(kimi::Identity {
                key: key.into(),
                session: "synthetic".into(),
                agent: None,
                parent_agent: None,
            }))
        },
    );
    let mut files = [file, run.claude("cache.jsonl", "cache")];
    let pass = sync_once(&run.ledger(), &mut files);
    assert_eq!(pass.kimi.confirmed_lines(), 257);
    assert_eq!(pass.kimi.files[0].through, Some(initial.len() as u64));
    assert_eq!(pass.kimi.files[0].outcome, Outcome::ReadThrough);
    assert!(run.ledger().get("kimi", "c").unwrap().is_none());
    let again = sync_once(&run.ledger(), &mut files);
    assert_eq!(again.kimi.confirmed_lines(), 1);
    assert_eq!(again.claude.confirmed_lines(), 0);
    assert_eq!(again.kimi.confirmed_bytes(), step.len() as u128);
    assert!(run.ledger().get("kimi", "c").unwrap().is_some());
}

#[test]
fn a_bad_second_batch_keeps_the_first_batch_and_reports_only_its_safe_failure_offset() {
    let run = Run::new();
    let good = row(MESSAGES, 4);
    let prefix = format!("{good}{}", "{\"type\":\"ignored\"}\n".repeat(255));
    let rejected = format!("{}private-SENTINEL-content\n", row(MESSAGES, 2));
    run.put(
        "private-SENTINEL-file.jsonl",
        &format!("{prefix}{rejected}"),
    );
    let mut files = [run.claude("private-SENTINEL-file.jsonl", "private-SENTINEL-stream")];
    let report = sync_once(&run.ledger(), &mut files);
    let f = &report.claude.files[0];
    assert_eq!(report.claude.status(), Status::Incomplete);
    assert_eq!(
        f.outcome,
        Outcome::Failed(Failure::RecordRejected {
            offset: (prefix.len() + row(MESSAGES, 2).len()) as u64
        })
    );
    assert_eq!(
        (f.confirmed_lines, f.confirmed_bytes, f.through),
        (256, prefix.len() as u64, Some(prefix.len() as u64))
    );
    assert_eq!(
        f.effects,
        agent_usage_monitor::ledger::Effects {
            inserted: 1,
            ..Default::default()
        }
    );
    assert_eq!(f.horizon, Some((prefix.len() + rejected.len()) as u64));
    assert!(!format!("{report:?}").contains("SENTINEL"));
    let db = run.ledger();
    let cache = db.get("claude", "msg_fixture_cache").unwrap().unwrap();
    assert!(
        db.get("claude", "msg_fixture_merge").unwrap().is_none(),
        "a good line in the rejected batch must not be booked"
    );
    drop(db);
    run.put(
        "private-SENTINEL-file.jsonl",
        &format!("{prefix}{}", row(MESSAGES, 2)),
    );
    let retry = sync_once(&run.ledger(), &mut files);
    assert_eq!(retry.claude.status(), Status::ReadThrough);
    assert_eq!(retry.claude.confirmed_lines(), 1);
    assert_eq!(
        run.ledger().get("claude", "msg_fixture_cache").unwrap(),
        Some(cache)
    );
    assert_eq!(
        run.ledger()
            .get("claude", "msg_fixture_merge")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(7)
    );
}

#[test]
fn a_committed_coverage_gap_is_reported_without_discarding_independent_rows() {
    let run = Run::new();
    let bad = "private-diagnostic-SENTINEL\n";
    run.put("wire.jsonl", &format!("{bad}{}", row(WIRE, 2)));
    run.put(
        "chosen.jsonl",
        &format!("{}{bad}{}", row(ROLLOUT, 1), row(ROLLOUT, 3)),
    );
    let mut files = [run.kimi("wire.jsonl", "k"), run.codex("chosen.jsonl", "c")];
    let report = sync_once(&run.ledger(), &mut files);
    for (source, lines) in [(&report.kimi, 2), (&report.codex, 3)] {
        assert_eq!(
            source.status(),
            Status::Incomplete,
            "acknowledged gaps are not complete coverage"
        );
        assert_eq!(source.files[0].outcome, Outcome::ReadThrough);
        assert_eq!(source.files[0].flagged_lines, 1);
        assert_eq!(source.confirmed_lines(), lines);
    }
    assert!(!format!("{report:?}").contains("SENTINEL"));
    let db = run.ledger();
    assert_eq!(db.kimi_deferred_count().unwrap(), 1);
    assert_eq!(db.codex_gap_count("c").unwrap(), 1);
    assert_eq!(db.events_between(i64::MIN, i64::MAX).unwrap().len(), 2);
}

#[test]
fn ambiguous_streams_are_rejected_before_reading_either_file_but_other_selections_continue() {
    let run = Run::new();
    run.put("first/wire.jsonl", row(WIRE, 2));
    run.put("second/wire.jsonl", row(WIRE, 2));
    run.put("only/wire.jsonl", row(WIRE, 2));
    run.put("chosen.jsonl", &codex_pair());
    let ambiguous = |relative| {
        SelectedFile::kimi(
            kimi::WireInput {
                sessions_root: &run.0,
                relative_wire: Path::new(relative),
                stream: "same",
            },
            |_, _| panic!("ambiguous stream was read"),
        )
    };
    let mut files = [
        ambiguous("first/wire.jsonl"),
        run.codex("chosen.jsonl", "same"),
        ambiguous("second/wire.jsonl"),
        run.kimi("only/wire.jsonl", "unique"),
    ];
    let pass = sync_once(&run.ledger(), &mut files);
    assert_eq!(pass.kimi.status(), Status::Incomplete);
    for (file, index) in pass.kimi.files[..2].iter().zip([0, 2]) {
        assert_eq!(file.index, index);
        assert_eq!(file.outcome, Outcome::Failed(Failure::DuplicateStream));
        assert_eq!(file.through, None);
        assert_eq!(file.confirmed_lines, 0);
    }
    assert_eq!(pass.kimi.files[2].index, 3);
    assert_eq!(pass.kimi.confirmed_lines(), 1);
    assert_eq!(pass.codex.status(), Status::ReadThrough);
    assert_eq!(run.ledger().cursor("kimi", "same").unwrap(), 0);
    assert_eq!(
        run.ledger()
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn a_changed_prefix_is_not_misreported_as_a_bad_record_or_silently_rewound() {
    let run = Run::new();
    run.put("chosen.jsonl", &codex_pair());
    let mut file = [run.codex("chosen.jsonl", "generation")];
    let first = sync_once(&run.ledger(), &mut file);
    let through = first.codex.files[0].through;
    let booked = run.ledger().get("codex", "synthetic-response-c").unwrap();
    run.put(
        "chosen.jsonl",
        &codex_pair().replace("synthetic-response-c", "synthetic-response-d"),
    );
    let fail = sync_once(&run.ledger(), &mut file);
    assert_eq!(
        fail.codex.files[0].outcome,
        Outcome::Failed(Failure::FileChanged)
    );
    assert_eq!(fail.codex.files[0].through, through);
    assert_eq!(fail.codex.confirmed_lines(), 0);
    assert_eq!(
        run.ledger().get("codex", "synthetic-response-c").unwrap(),
        booked
    );
    assert!(
        run.ledger()
            .get("codex", "synthetic-response-d")
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_readonly_ledger_does_not_turn_a_storage_failure_into_missing_input_or_committed_progress() {
    let run = Run::new();
    run.put("wire.jsonl", row(WIRE, 2));
    run.put("later.jsonl", &codex_pair());
    let path = run.0.join("usage.sqlite3");
    drop(run.ledger());
    let read_only = Ledger::open_dashboard_readonly(&path).unwrap().unwrap();
    let mut files = [run.kimi("wire.jsonl", "k"), run.codex("later.jsonl", "c")];
    let fail = sync_once(&read_only, &mut files);
    for source in [&fail.kimi, &fail.codex] {
        assert_eq!(source.status(), Status::Failed);
        assert_eq!(
            source.files[0].outcome,
            Outcome::Failed(Failure::LedgerReadOnly)
        );
        assert_eq!(source.files[0].through, Some(0));
        assert_eq!(source.confirmed_lines(), 0);
    }
    drop(read_only);
    let ledger = run.ledger();
    assert!(
        ledger
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .is_empty()
    );
    assert_eq!(ledger.cursor("kimi", "k").unwrap(), 0);
    assert_eq!(ledger.cursor("codex", "c").unwrap(), 0);
    let retry = sync_once(&ledger, &mut files);
    assert_eq!(retry.kimi.confirmed_lines(), 1);
    assert_eq!(retry.codex.confirmed_lines(), 2);
}

#[test]
fn a_trailing_fragment_is_not_a_failure_nor_a_confirmed_line_until_lf_arrives() {
    use std::io::Write;
    let run = Run::new();
    let good = row(MESSAGES, 4);
    let next = row(MESSAGES, 2);
    let prefix = format!("{good}{}", next.trim_end_matches('\n'));
    run.put("snapshot.jsonl", &prefix);
    run.put("empty.jsonl", "");
    let mut files = [
        run.claude("snapshot.jsonl", "partial"),
        run.codex("empty.jsonl", "empty"),
    ];
    let first = sync_once(&run.ledger(), &mut files);
    let p = &first.claude.files[0];
    assert_eq!(first.claude.status(), Status::Incomplete);
    assert_eq!(p.outcome, Outcome::AwaitingLine);
    assert_eq!(
        (p.through, p.horizon),
        (Some(good.len() as u64), Some(prefix.len() as u64))
    );
    assert_eq!(
        (p.confirmed_lines, p.confirmed_bytes),
        (1, good.len() as u64)
    );
    assert_eq!(first.codex.status(), Status::ReadThrough);
    assert_eq!(first.codex.files[0].horizon, Some(0));
    assert_eq!(first.kimi.status(), Status::NotSelected);
    let revision = run.ledger().source_revision("claude").unwrap();
    let waiting = sync_once(&run.ledger(), &mut files);
    assert_eq!(waiting.claude.files[0].outcome, Outcome::AwaitingLine);
    assert_eq!(waiting.claude.confirmed_lines(), 0);
    assert_eq!(run.ledger().source_revision("claude").unwrap(), revision);
    fs::OpenOptions::new()
        .append(true)
        .open(run.0.join("snapshot.jsonl"))
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    let done = sync_once(&run.ledger(), &mut files);
    assert_eq!(done.claude.status(), Status::ReadThrough);
    assert_eq!(
        (done.claude.confirmed_lines(), done.claude.confirmed_bytes()),
        (1, next.len() as u128)
    );
    assert_eq!(
        run.ledger()
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn a_writer_overtaking_the_same_cursor_is_not_counted_as_this_pass_progress() {
    let run = Run::new();
    let prefix = format!(
        "{}{}",
        row(WIRE, 2),
        "{\"type\":\"step.start\"}\n".repeat(255)
    );
    run.put("wire.jsonl", &format!("{prefix}{}", row(WIRE, 2)));
    run.put("other.jsonl", row(MESSAGES, 4));
    let mut files = [
        run.kimi("wire.jsonl", "shared"),
        SelectedFile::claude(
            claude::Input {
                root: &run.0,
                relative_jsonl: Path::new("other.jsonl"),
                stream: "other",
            },
            |_| {
                let progress = kimi::sync_file(
                    &run.ledger(),
                    kimi::WireInput {
                        sessions_root: &run.0,
                        relative_wire: Path::new("wire.jsonl"),
                        stream: "shared",
                    },
                    |_, _| {
                        Some(kimi::Binding::Independent(kimi::Identity {
                            key: "winner".into(),
                            session: "synthetic".into(),
                            agent: None,
                            parent_agent: None,
                        }))
                    },
                )
                .unwrap();
                assert_eq!(progress.complete_lines, 1);
                Some(claude::Evidence::Snapshot {
                    stamp: claude::Stamp {
                        stage: claude::Stage::Terminal,
                        revision: 1,
                    },
                    association: None,
                })
            },
        ),
    ];
    let pass = sync_once(&run.ledger(), &mut files);
    assert_eq!(pass.kimi.status(), Status::Incomplete);
    assert_eq!(
        pass.kimi.files[0].outcome,
        Outcome::Failed(Failure::Conflict)
    );
    assert_eq!(pass.kimi.files[0].through, Some(prefix.len() as u64));
    assert_eq!(pass.kimi.confirmed_lines(), 256);
    assert_eq!(
        pass.kimi.effects().inserted,
        1,
        "the winning writer's row belongs to its own transaction"
    );
    assert!(run.ledger().cursor("kimi", "shared").unwrap() > prefix.len() as u64);
    assert_eq!(pass.claude.status(), Status::ReadThrough);
    let retry = sync_once(&run.ledger(), &mut files);
    assert_eq!(retry.kimi.confirmed_lines(), 0);
    assert_eq!(retry.kimi.status(), Status::ReadThrough);
    assert_eq!(
        run.ledger()
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .len(),
        3
    );
}
