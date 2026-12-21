#![cfg(any(target_os = "macos", target_os = "linux"))]
use agent_usage_monitor::{
    collector::{Collector, Round},
    ledger::Ledger,
    monitor::Phase,
};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

const KIMI: &str = "kimi/sessions/wm_demo/session_A/agents/one/wire.jsonl";
const NOW: i64 = 1_735_689_600_000;

struct Run(PathBuf, Value);
impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "alpha-collector-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(
            root,
            serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap(),
        )
    }
    fn db(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }
    fn collector<'a>(&self, db: &'a Ledger) -> Collector<'a> {
        Collector::new(db, self.0.join("kimi"), self.0.join("codex"))
    }
    fn append(&self, path: &str, bytes: &[u8]) {
        let file = self.0.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
    fn line(&self, path: &str, record: &Value) {
        self.append(path, format!("{record}\n").as_bytes());
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn poll(reader: &mut Collector<'_>, time: i64) -> Round {
    reader.poll(NOW + time, &AtomicBool::new(false), |_| {})
}

#[test]
fn append_and_reopen_only_notify_for_new_committed_history() {
    let run = Run::new();
    run.line(KIMI, &run.1["end"][0]);
    {
        let db = run.db();
        let mut reader = run.collector(&db);
        let first = poll(&mut reader, 5000);
        assert!(first.changed && first.signals.is_empty());
        assert_eq!(first.sources[0].phase, Phase::Following);
        assert_eq!(first.sources[0].last_success_ms, Some(NOW + 5000));
        assert_eq!(
            db.get("kimi", "a").unwrap().unwrap().tokens.output,
            Some(120)
        );
        run.line(KIMI, &run.1["speed"][1]);
        let added = poll(&mut reader, 6000);
        assert!(added.changed);
        assert_eq!(added.sources[0].lines, "1");
        assert!(!poll(&mut reader, 7000).changed);
    }
    run.line(KIMI, &run.1["speed"][1]);
    let db = run.db();
    let reopened = poll(&mut run.collector(&db), 8000);
    assert!(!reopened.changed && reopened.signals.is_empty());
    assert_eq!(reopened.sources[0].lines, "1");
    assert_eq!(
        db.get("kimi", "e").unwrap().unwrap().tokens.output,
        Some(90)
    );
    assert_eq!(db.events_between(NOW, NOW + 9000).unwrap().len(), 2);
}

use agent_usage_monitor::monitor::{SignalKind, Tool};
const CODEX: &str = "codex/sessions/2025/01/01/rollout-demo.jsonl";
const ARCHIVE: &str = "codex/archived_sessions/rollout-demo.jsonl";

#[test]
fn three_independent_responses_observed_before_end_then_290_output_and_archive_replay() {
    let run = Run::new();
    run.append(KIMI, b"");
    run.line(CODEX, &run.1["header"]);
    let db = run.db();
    let mut reader = run.collector(&db);
    let scan = poll(&mut reader, 0);
    assert!(scan.signals.is_empty() && !scan.changed);
    for (group, at, expected) in [
        ("first", 1000, [SignalKind::Count(0); 3]),
        (
            "second",
            3000,
            [
                SignalKind::Count(120),
                SignalKind::Count(80),
                SignalKind::Count(90),
            ],
        ),
        ("end", 4000, [SignalKind::End; 3]),
    ] {
        for (index, path) in [KIMI, KIMI, CODEX].iter().enumerate() {
            run.line(path, &run.1[group][index]);
        }
        let round = poll(&mut reader, at + 50);
        assert_eq!(round.changed, group == "end");
        assert_eq!(round.signals.len(), 3);
        for (i, signal) in round.signals.iter().enumerate() {
            assert_eq!(signal.key.source, [Tool::Kimi, Tool::Kimi, Tool::Codex][i]);
            assert_eq!(signal.key.session, ["A", "A", "B"][i]);
            assert_eq!(signal.key.agent, ["one", "two", "main"][i]);
            assert_eq!(signal.key.response, ["a", "b", "c"][i]);
            assert_eq!(signal.model.as_deref(), Some("alpha"));
            assert_eq!(signal.source_ms, NOW + at);
            assert_eq!(signal.observed_ms, NOW + at + 50);
            assert_eq!(signal.kind, expected[i]);
        }
    }
    run.append(ARCHIVE, b"");
    fs::copy(run.0.join(CODEX), run.0.join(ARCHIVE)).unwrap();
    let copied = poll(&mut reader, 5000);
    assert_eq!(copied.sources[1].finished, 2);
    assert!(copied.signals.is_empty() && !copied.changed);
    run.line(ARCHIVE, &run.1["second"][2]);
    let replay = poll(&mut reader, 6000);
    assert!(replay.signals.is_empty() && !replay.changed);
    let rows = db.events_between(NOW, NOW + 10000).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter().map(|r| r.tokens.output.unwrap()).sum::<u64>(),
        290
    );
}

use agent_usage_monitor::monitor::Problem;
#[test]
fn torn_line_reset_and_replacement_require_catch_up_before_live_evidence() {
    let run = Run::new();
    let db = run.db();
    let mut reader = run.collector(&db);
    let mut active = run.1["first"][0].clone();
    active["type"] = "alpha.active".into();
    active.as_object_mut().unwrap().remove("count");
    run.line(KIMI, &active);
    assert!(poll(&mut reader, 1000).signals.is_empty());
    run.append(KIMI, format!("{active}\r").as_bytes());
    let torn = poll(&mut reader, 1100);
    assert!(torn.signals.is_empty());
    assert_eq!(torn.sources[0].problem, Some(Problem::PartialLine));
    assert_eq!(torn.sources[0].phase, Phase::Partial);
    assert_eq!(torn.sources[0].lines, "0");
    assert_eq!(torn.sources[0].last_success_ms, Some(NOW + 1000));
    run.append(KIMI, b"\n");
    let catchup = poll(&mut reader, 1200);
    assert_eq!(catchup.sources[0].lines, "1");
    assert!(catchup.signals.is_empty());
    reader.reset();
    run.line(KIMI, &active);
    assert!(poll(&mut reader, 1300).signals.is_empty());
    fs::rename(run.0.join(KIMI), run.0.join("old")).unwrap();
    run.line(KIMI, &active);
    assert!(poll(&mut reader, 1400).signals.is_empty());
    for kind in ["alpha.active", "alpha.noCounter", "alpha.cancel"] {
        active["type"] = kind.into();
        active["timestamp"] = "2025-01-01T00:00:02Z".into();
        run.line(KIMI, &active);
    }
    let followed = poll(&mut reader, 2000);
    assert_eq!(
        followed.signals.iter().map(|s| s.kind).collect::<Vec<_>>(),
        [
            SignalKind::Active,
            SignalKind::NoCounter,
            SignalKind::Cancel
        ]
    );
    assert!(!followed.changed);
}

use agent_usage_monitor::sync::Source;
#[test]
fn unreadable_archive_preserves_success_while_current_files_commit_and_missing_kimi_recovers() {
    use std::os::unix::fs::PermissionsExt;
    let run = Run::new();
    run.line(CODEX, &run.1["header"]);
    let db = run.db();
    let mut reader = run.collector(&db);
    let first = poll(&mut reader, 0);
    assert_eq!(first.sources[0].phase, Phase::Failed);
    assert_eq!(first.sources[0].problem, Some(Problem::NotFound));
    assert_eq!(first.sources[1].phase, Phase::Following);
    assert_eq!(first.sources[1].last_success_ms, Some(NOW));
    run.line(KIMI, &run.1["end"][0]);
    run.line(CODEX, &run.1["end"][2]);
    let archive = run.0.join("codex/archived_sessions");
    fs::create_dir(&archive).unwrap();
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o000)).unwrap();
    let partial = poll(&mut reader, 5000);
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(partial.sources[0].last_success_ms, Some(NOW + 5000));
    assert_eq!(partial.sources[1].phase, Phase::Partial);
    assert_eq!(partial.sources[1].problem, Some(Problem::PermissionDenied));
    assert_eq!(partial.sources[1].last_success_ms, Some(NOW));
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), Some(NOW));
    assert_eq!(db.events_between(NOW, NOW + 5000).unwrap().len(), 2);
    assert!(partial.changed);
    assert_eq!(
        poll(&mut reader, 6000).sources[1].last_success_ms,
        Some(NOW + 6000)
    );
}

#[test]
fn damaged_lines_do_not_hide_independent_history_or_lose_gaps_on_restart() {
    let run = Run::new();
    run.append(KIMI, b"malformed-private\n");
    run.line(KIMI, &run.1["end"][0]);
    run.line(CODEX, &run.1["header"]);
    run.append(CODEX, b"malformed-private\n");
    run.line(CODEX, &run.1["end"][2]);
    for (time, changed) in [(5000, true), (6000, false)] {
        let db = run.db();
        let round = poll(&mut run.collector(&db), time);
        assert_eq!(round.changed, changed);
        assert_eq!(db.events_between(NOW, NOW + 5000).unwrap().len(), 2);
        for state in &round.sources {
            assert_eq!(state.phase, Phase::Partial);
            assert_eq!(state.problem, Some(Problem::Gap));
            assert_eq!(state.gaps, "1");
            assert_eq!(state.last_success_ms, None);
        }
        assert!(
            !serde_json::to_string(&round.sources)
                .unwrap()
                .contains("private")
        );
    }
}

#[test]
fn codex_header_and_response_must_match_proof_and_cannot_publish_rolled_back_counts() {
    for field in ["header", "session", "response"] {
        let run = Run::new();
        let db = run.db();
        let mut reader = run.collector(&db);
        let mut header = run.1["header"].clone();
        let mut end = run.1["end"][2].clone();
        if field == "header" {
            header["alpha"]["session"] = "other".into();
        } else {
            end["alpha"][field] = "other".into();
        }
        run.append(CODEX, b"");
        assert!(!poll(&mut reader, 0).changed);
        run.line(CODEX, &header);
        run.line(CODEX, &run.1["first"][2]);
        run.line(CODEX, &end);
        let failed = poll(&mut reader, 5000);
        assert!(failed.signals.is_empty() && !failed.changed);
        assert_eq!(failed.sources[1].phase, Phase::Failed);
        assert_eq!(failed.sources[1].problem, Some(Problem::Unsupported));
        assert_eq!(failed.sources[1].lines, "0");
        assert_eq!(failed.sources[1].last_success_ms, Some(NOW));
        fs::write(run.0.join(CODEX), b"").unwrap();
        run.line(CODEX, &run.1["header"]);
        run.line(CODEX, &run.1["end"][2]);
        let retry = poll(&mut reader, 6000);
        assert!(retry.changed && retry.signals.is_empty());
        assert_eq!(retry.sources[1].lines, "2");
    }
}

#[test]
fn exit_while_sqlite_is_committing_drains_one_batch_then_restarts_as_history() {
    use agent_usage_monitor::{
        live::Live,
        monitor::{Range, Scope},
    };
    use rusqlite::{Connection, ErrorCode};
    use std::{
        thread,
        time::{Duration, Instant},
    };

    let run = Run::new();
    run.append(KIMI, b"");
    run.line(CODEX, &run.1["header"]);
    let assert_no_recent = |collector: &Collector<'_>| {
        let scope = Scope {
            range: Range::Today,
            zone: "UTC".into(),
            source: None,
            model: None,
        };
        let view = Live::default().read(&scope, NOW, NOW + 9000, &collector.recent().snapshot());
        assert!(view.recent.is_none());
    };
    {
        let db = run.db();
        let mut reader = run.collector(&db);
        let initial = poll(&mut reader, 0);
        assert!(
            initial
                .sources
                .iter()
                .all(|s| s.last_success_ms == Some(NOW))
        );
        run.line(KIMI, &run.1["first"][0]);
        run.line(KIMI, &run.1["speed"][0]);
        run.line(KIMI, &run.1["speed"][1]);
        run.line(CODEX, &run.1["end"][2]);

        // In rollback-journal mode our SHARED lock lets the first write proceed but
        // prevents COMMIT. New readers are blocked once that writer is PENDING.
        let path = run.0.join("usage.sqlite3");
        let blocker = Connection::open(&path).unwrap();
        let mode: String = blocker
            .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
        blocker
            .execute_batch("BEGIN; SELECT * FROM sqlite_schema;")
            .unwrap();
        let probe = Connection::open(&path).unwrap();
        probe.busy_timeout(Duration::ZERO).unwrap();
        let cancel = &AtomicBool::new(false);
        let stopped = thread::scope(|threads| {
            threads.spawn(move || {
                let start = Instant::now();
                loop {
                    match probe.execute_batch("SELECT * FROM sqlite_schema;") {
                        Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => break,
                        Err(e) => panic!("unexpected lock probe error: {e}"),
                        Ok(()) => {
                            assert!(
                                start.elapsed() < Duration::from_secs(4),
                                "no commit reached the read lock"
                            );
                            thread::yield_now();
                        }
                    }
                }
                cancel.store(true, Ordering::Release);
                blocker.execute_batch("ROLLBACK").unwrap();
            });
            reader.poll(NOW + 6500, cancel, |_| {})
        });
        assert!(stopped.changed && stopped.signals.is_empty());
        assert_no_recent(&reader);
        assert_eq!(stopped.sources[0].lines, "3");
        assert_eq!(stopped.sources[1].lines, "0");
        for state in &stopped.sources {
            assert_eq!(state.phase, Phase::Cancelled);
            assert_eq!(state.last_success_ms, Some(NOW));
        }
    }
    run.line(KIMI, &run.1["speed"][2]);
    let db = run.db();
    assert_eq!(db.events_between(NOW, NOW + 9000).unwrap().len(), 2);
    assert_eq!(
        db.get("kimi", "d").unwrap().unwrap().tokens.output,
        Some(10)
    );
    assert_eq!(
        db.get("kimi", "e").unwrap().unwrap().tokens.output,
        Some(90)
    );
    assert!(db.get("codex", "c").unwrap().is_none());
    let mut reader = run.collector(&db);
    let resumed = poll(&mut reader, 9000);
    assert!(resumed.changed && resumed.signals.is_empty());
    for state in &resumed.sources {
        assert_eq!(state.phase, Phase::Following);
        assert_eq!(state.lines, "1");
        assert_eq!(state.last_success_ms, Some(NOW + 9000));
    }
    assert_no_recent(&reader);
    assert!(!poll(&mut reader, 9100).changed);
    assert_eq!(db.events_between(NOW, NOW + 9000).unwrap().len(), 4);
    assert_eq!(
        db.get("kimi", "f").unwrap().unwrap().tokens.output,
        Some(60)
    );
    assert_eq!(
        db.get("codex", "c").unwrap().unwrap().tokens.output,
        Some(90)
    );
}

#[test]
fn cancelling_between_batches_keeps_only_committed_work_and_reopens_at_cursor() {
    let run = Run::new();
    let cancel = AtomicBool::new(false);
    {
        run.append(KIMI, b"");
        let db = run.db();
        let mut reader = run.collector(&db);
        poll(&mut reader, 0);
        run.line(KIMI, &run.1["end"][0]);
        run.append(
            KIMI,
            format!("{}\n", run.1["first"][1]).repeat(255).as_bytes(),
        );
        run.line(KIMI, &run.1["end"][1]);
        let mut seen = Vec::new();
        let stopped = reader.poll(NOW + 5000, &cancel, |states| {
            let state = &states[0];
            if state.phase == Phase::Scanning && state.files == 1 {
                seen.push((state.lines.clone(), state.finished));
                if state.lines == "256" {
                    cancel.store(true, Ordering::Release);
                }
            }
        });
        assert_eq!(seen, [("0".into(), 0), ("256".into(), 0)]);
        assert!(stopped.changed && stopped.signals.is_empty());
        assert_eq!(stopped.sources[0].phase, Phase::Cancelled);
        assert_eq!(stopped.sources[0].lines, "256");
        assert_eq!(db.last_sync_success_ms(Source::Kimi).unwrap(), Some(NOW));
        assert!(db.get("kimi", "a").unwrap().is_some());
        assert!(db.get("kimi", "b").unwrap().is_none());
        let skipped = reader.poll(NOW + 6000, &cancel, |_| {});
        assert_eq!(skipped.sources[0].phase, Phase::Cancelled);
        assert!(!skipped.changed);
    }
    let db = run.db();
    let resumed = poll(&mut run.collector(&db), 7000);
    assert_eq!(resumed.sources[0].lines, "1");
    assert!(resumed.changed && resumed.signals.is_empty());
    assert_eq!(db.events_between(NOW, NOW + 5000).unwrap().len(), 2);
}

#[test]
fn rollback_in_observation_time_breaks_continuity_and_alias_only_repairs_model() {
    let run = Run::new();
    let db = run.db();
    let mut reader = run.collector(&db);
    run.append(KIMI, b"");
    poll(&mut reader, 8000);
    let mut step = run.1["end"][0].clone();
    step["payload"].as_object_mut().unwrap().remove("model");
    run.line(KIMI, &step);
    run.line(KIMI, &run.1["second"][1]);
    let back = poll(&mut reader, 5000);
    assert!(back.changed && back.signals.is_empty());
    let mut alias = run.1["end"][0].clone();
    alias["type"] = "usage.record".into();
    alias["payload"]["usage"]["output_tokens"] = 999.into();
    run.line(KIMI, &alias);
    let corrected = poll(&mut reader, 6000);
    assert!(corrected.changed && corrected.signals.is_empty());
    let row = db.get("kimi", "a").unwrap().unwrap();
    assert_eq!(row.raw_model.as_deref(), Some("alpha"));
    assert_eq!(row.tokens.output, Some(120));
    run.line(KIMI, &alias);
    assert!(!poll(&mut reader, 7000).changed);
}

#[test]
fn readonly_failure_does_not_publish_signals_or_advance_past_a_frozen_horizon() {
    let run = Run::new();
    run.append(KIMI, b"");
    {
        let db = run.db();
        poll(&mut run.collector(&db), 0);
    }
    {
        let db = Ledger::open_dashboard_readonly(&run.0.join("usage.sqlite3"))
            .unwrap()
            .unwrap();
        let mut reader = run.collector(&db);
        poll(&mut reader, 500);
        run.line(KIMI, &run.1["first"][0]);
        run.line(KIMI, &run.1["end"][0]);
        let failed = poll(&mut reader, 4500);
        assert_eq!(failed.sources[0].problem, Some(Problem::Storage));
        assert_eq!(failed.sources[0].last_success_ms, Some(NOW));
        assert_eq!(failed.sources[0].lines, "0");
        assert!(!failed.changed && failed.signals.is_empty());
    }
    let db = run.db();
    let mut reader = run.collector(&db);
    let mut appended = false;
    let recovered = reader.poll(NOW + 5000, &AtomicBool::new(false), |states| {
        if states[0].files == 1 && !appended {
            run.line(KIMI, &run.1["speed"][1]);
            appended = true;
        }
    });
    assert!(recovered.changed && recovered.signals.is_empty());
    assert_eq!(recovered.sources[0].lines, "2");
    assert_eq!(db.events_between(NOW, NOW + 9000).unwrap().len(), 1);
    let follow = poll(&mut reader, 6500);
    assert_eq!(follow.sources[0].lines, "1");
    assert_eq!(follow.signals.len(), 1);
    assert_eq!(follow.signals[0].key.response, "e");
}

#[test]
fn completed_prefix_is_observable_before_fragment_but_repaired_fragment_is_history() {
    let run = Run::new();
    run.append(KIMI, b"");
    let db = run.db();
    let mut reader = run.collector(&db);
    poll(&mut reader, 0);
    run.line(KIMI, &run.1["first"][0]);
    run.append(KIMI, run.1["second"][0].to_string().as_bytes());
    let prefix = poll(&mut reader, 3100);
    assert_eq!(prefix.sources[0].lines, "1");
    assert_eq!(prefix.sources[0].phase, Phase::Partial);
    assert_eq!(prefix.signals.len(), 1);
    assert_eq!(prefix.signals[0].kind, SignalKind::Count(0));
    run.append(KIMI, b"\n");
    assert!(poll(&mut reader, 3200).signals.is_empty());
    run.line(KIMI, &run.1["end"][0]);
    let terminal = poll(&mut reader, 4000);
    assert!(terminal.changed);
    assert_eq!(terminal.signals.len(), 1);
    assert_eq!(terminal.signals[0].kind, SignalKind::End);
}

#[test]
fn a_gap_breaks_only_the_affected_counter_segment_and_keeps_committed_cancellations() {
    use agent_usage_monitor::{
        live::Live,
        monitor::{NoRate, Range, Scope},
    };

    let run = Run::new();
    let db = run.db();
    run.append(KIMI, b"");
    run.line(CODEX, &run.1["header"]);
    let mut reader = run.collector(&db);
    let mut live = Live::default();
    let scope = Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    };
    let mut sample = |at| {
        let mut round = poll(&mut reader, at);
        assert!(!round.changed);
        round.publish_live(&mut live, &[]);
        live.read(&scope, NOW, NOW + at, &reader.recent().snapshot())
            .active
    };
    assert!(sample(500).is_empty());
    for (i, path) in [KIMI, KIMI, CODEX].iter().enumerate() {
        run.line(path, &run.1["first"][i]);
    }
    assert_eq!(sample(1500).len(), 3);
    run.append(KIMI, b"malformed\n");
    let mut cancel = run.1["first"][1].clone();
    cancel["type"] = "alpha.cancel".into();
    cancel["timestamp"] = "2025-01-01T00:00:02Z".into();
    run.line(KIMI, &cancel);
    sample(2100);
    sample(2500);
    for (i, path) in [KIMI, KIMI, CODEX].iter().enumerate() {
        run.line(path, &run.1["second"][i]);
    }
    let active = sample(3500);
    assert_eq!(active[0].tok_s, None, "cannot bridge the damaged segment");
    assert_eq!(active[0].reason, Some(NoRate::Waiting));
    assert_eq!(active.len(), 2, "the cancelled Kimi row must not revive");
    assert_eq!(active[1].source, Tool::Codex);
    assert_eq!(active[1].tok_s, Some(45.));
    let mut next = run.1["second"][0].clone();
    next["count"] = 160.into();
    next["timestamp"] = "2025-01-01T00:00:04Z".into();
    run.line(KIMI, &next);
    assert_eq!(sample(4500)[0].tok_s, Some(40.));
}

#[test]
fn a_repaired_fragment_or_replaced_file_cannot_bridge_two_counter_points() {
    use agent_usage_monitor::{
        live::Live,
        monitor::{Range, Scope},
    };

    for repair in [true, false] {
        let run = Run::new();
        let db = run.db();
        run.append(KIMI, b"");
        let mut reader = run.collector(&db);
        let mut live = Live::default();
        let mut apply = |at| poll(&mut reader, at).publish_live(&mut live, &[]);
        apply(500);
        run.line(KIMI, &run.1["first"][0]);
        apply(1500);
        if repair {
            run.append(KIMI, run.1["first"][0].to_string().as_bytes());
            apply(2000);
            run.append(KIMI, b"\n");
        } else {
            fs::rename(run.0.join(KIMI), run.0.join("rotated")).unwrap();
            run.append(KIMI, b"");
        }
        apply(2500);
        run.line(KIMI, &run.1["second"][0]);
        apply(3500);
        let scope = Scope {
            range: Range::Today,
            zone: "UTC".into(),
            source: None,
            model: None,
        };
        let active = live
            .read(&scope, NOW, NOW + 3500, &reader.recent().snapshot())
            .active;
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].source_ms, NOW + 3000);
        assert_eq!(active[0].tok_s, None);
    }
}

#[test]
fn cancelled_keys_remain_closed_across_clock_breaks_and_their_catch_up() {
    use agent_usage_monitor::{
        live::Live,
        monitor::{Range, Scope},
    };
    let scope = Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    };
    for resumption in [1100, 16_500] {
        let run = Run::new();
        let db = run.db();
        run.append(KIMI, b"");
        run.line(CODEX, &run.1["header"]);
        let mut reader = run.collector(&db);
        let mut live = Live::default();
        let mut publish = |time| {
            let mut round = poll(&mut reader, time);
            let published = round.signals.len();
            round.publish_live(&mut live, &[]);
            let view = live.read(&scope, NOW, NOW + time, &reader.recent().snapshot());
            (published, view)
        };
        publish(500);
        let mut cancel = run.1["first"][0].clone();
        cancel["type"] = "alpha.cancel".into();
        run.line(KIMI, &cancel);
        assert_eq!(publish(1500).0, 1);
        let mut catch_up = run.1["first"][2].clone();
        catch_up["type"] = "alpha.cancel".into();
        run.line(CODEX, &catch_up);
        run.line(KIMI, &run.1["first"][1]);
        let (online, recovered) = publish(resumption);
        assert_eq!(online, 0);
        assert!(recovered.active.is_empty() && recovered.recent.is_none());
        for (idx, path) in [KIMI, KIMI, CODEX].iter().enumerate() {
            let mut count = run.1["second"][idx].clone();
            if idx == 1 {
                count["model"] = "fresh-model".into();
            }
            let second = resumption / 1000 + 1;
            count["timestamp"] = format!("2025-01-01T00:00:{second:02}Z").into();
            run.line(path, &count);
        }
        let (signals, fresh) = publish(resumption + 1000);
        assert_eq!(signals, 3);
        assert_eq!(fresh.active.len(), 1);
        assert_eq!(fresh.active[0].source, Tool::Kimi);
        assert_eq!(fresh.active[0].raw_model.as_deref(), Some("fresh-model"));
        assert_eq!(fresh.active[0].tok_s, None);
    }
}

#[test]
fn clock_breaks_catch_up_history_once_then_require_fresh_online_samples() {
    use agent_usage_monitor::{
        live::Live,
        monitor::{Range, Scope},
    };
    let scope = Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    };
    // The previous poll was at +5.5s. Exactly ten seconds is still continuous.
    for (second, offset, catch_up) in [(15, 501, true), (3, 500, true), (15, 500, false)] {
        let run = Run::new();
        let db = run.db();
        run.append(KIMI, b"");
        let mut reader = run.collector(&db);
        let mut live = Live::default();
        let mut apply = |at| {
            let mut round = poll(&mut reader, at);
            let published = round.signals.len();
            round.publish_live(&mut live, &[]);
            let view = live.read(&scope, NOW, NOW + at, &reader.recent().snapshot());
            (published, view)
        };
        let append = |mut record: Value, at| {
            record["timestamp"] = format!("2025-01-01T00:00:{at:02}Z").into();
            run.line(KIMI, &record);
        };
        apply(500);
        run.line(KIMI, &run.1["first"][0]);
        apply(1500);
        run.line(KIMI, &run.1["speed"][0]);
        let (_, before) = apply(5500);
        assert_eq!(before.active.len(), 1);
        assert_eq!(before.recent.unwrap().samples, 1);

        append(run.1["second"][0].clone(), second);
        append(run.1["speed"][1].clone(), second);
        let now = second * 1000 + offset;
        let (published, after) = apply(now);
        assert_eq!(published, if catch_up { 0 } else { 2 });
        if catch_up {
            assert!(after.active.is_empty() && after.recent.is_none());
        } else {
            assert_eq!(after.active.len(), 1);
            assert_eq!(after.recent.unwrap().samples, 2);
        }
        assert_eq!(db.events_between(NOW, NOW + 20_000).unwrap().len(), 2);
        assert_eq!(apply(now + 1).0, 0, "already committed cursor was replayed");

        append(run.1["first"][0].clone(), second + 1);
        let (_, first) = apply(now + 1000);
        assert_eq!(first.active.len(), 1);
        assert_eq!(first.active[0].tok_s, None);
        append(run.1["second"][0].clone(), second + 2);
        append(run.1["speed"][2].clone(), second + 2);
        let (_, resumed) = apply(now + 2000);
        assert_eq!(resumed.active[0].tok_s, Some(120.));
        let recent = resumed.recent.unwrap();
        assert_eq!(recent.samples, if catch_up { 1 } else { 3 });
        if catch_up {
            assert_eq!(recent.median_tok_s, 60.);
        }
        assert_eq!(db.events_between(NOW, NOW + 20_000).unwrap().len(), 3);
    }
}
