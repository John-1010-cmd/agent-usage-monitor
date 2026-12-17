use super::*;
use agent_usage_monitor::{
    recent::{Pass, Recent, Timing},
    sync::Source,
};
use std::{
    io::Write,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const EPOCH: i64 = 1_735_689_600_000;
const NESTED: &str = include_str!("../fixtures/kimi-nested/wire.jsonl");
const FILE: &str = "selected/wire.jsonl";

fn time(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(EPOCH as u64 + ms)
}

fn append(run: &Run, path: &str, content: &str) {
    fs::OpenOptions::new()
        .append(true)
        .open(run.0.join(path))
        .unwrap()
        .write_all(content.as_bytes())
        .unwrap();
}

fn step(uuid: &str) -> kimi::nested::Step {
    kimi::nested::Step {
        agent: "demo-worker".into(),
        turn_id: "turn-demo".into(),
        message_id: "message-demo".into(),
        uuid: uuid.into(),
    }
}

fn nested<'a>(run: &'a Run, lines: &'a [(u64, &'a str)]) -> SelectedFile<'a> {
    SelectedFile::kimi_nested(
        kimi::WireInput {
            sessions_root: &run.0,
            relative_wire: Path::new(FILE),
            stream: "private-stream",
        },
        kimi::nested::Profile {
            session: "private-session",
            time: kimi::nested::TimeUnit::UnixMilliseconds,
            input_other_is_new: true,
            stream_is_generation: true,
        },
        move |offset| {
            let (_, id) = lines
                .iter()
                .find(|(at, _)| *at == offset)
                .expect("verified line offset");
            Some(kimi::nested::Evidence::Independent(step(id)))
        },
    )
}

#[test]
fn only_a_new_terminal_after_catchup_enters_recent_but_both_survive_reopen() {
    let run = Run::new();
    let old = row(NESTED, 2);
    run.put(FILE, old);
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    let lines = [(0, "end-demo"), (old.len() as u64, "new-step")];
    let mut files = [nested(&run, &lines)];
    let first = recent.sync_once(&mut files, Pass::Follow, || time(3_000));
    assert_eq!(first.kimi.effects().inserted, 1);
    assert_eq!(first.kimi.files[0].horizon, Some(old.len() as u64));
    assert_eq!(recent.summary(time(3_000), None), None);
    let next = old
        .replace("end-demo", "new-step")
        .replace("9602123", "9605123");
    append(&run, FILE, &next);
    let second = recent.sync_once(&mut files, Pass::Follow, || time(6_000));
    assert_eq!(second.kimi.effects().inserted, 1);
    assert_eq!(second.kimi.confirmed_lines(), 1);
    let summary = recent.summary(time(6_000), None).unwrap();
    assert_eq!(summary.samples, 1);
    assert_eq!(summary.median_tok_s, 12.0);
    assert_eq!(summary.last_completed_ms, EPOCH + 5_123);
    assert_eq!(summary.last_observed_ms, EPOCH + 6_000);
    assert_eq!(summary.timing, Timing::KimiStream);
    assert_eq!(
        recent.summary(time(6_000), Some(Source::Kimi)),
        Some(summary)
    );
    assert_eq!(recent.summary(time(6_000), Some(Source::Codex)), None);
    drop(recent);
    drop(db);
    let db = Ledger::open_dashboard_readonly(&run.0.join("usage.sqlite3"))
        .unwrap()
        .unwrap();
    assert_eq!(db.events_between(EPOCH, EPOCH + 6_000).unwrap().len(), 2);
    for id in ["end-demo", "new-step"] {
        let row = db
            .get("kimi", &step(id).key("private-session"))
            .unwrap()
            .unwrap();
        assert_eq!(row.tokens.output, Some(18));
    }
}

fn terminal(ms: i64, output: u64, duration: Option<u64>) -> String {
    let timestamp = chrono::DateTime::from_timestamp_millis(EPOCH + ms)
        .unwrap()
        .to_rfc3339();
    let line = serde_json::json!({"type":"step.end", "timestamp":timestamp, "payload":{
        "usage":{"output_tokens":output}, "llmStreamDurationMs":duration,
        "totalDurationMs":20000, "timeToFirstTokenMs":100
    }});
    format!("{line}\n")
}

fn independent(key: &str) -> kimi::Binding {
    kimi::Binding::Independent(kimi::Identity {
        key: key.into(),
        session: "private-session".into(),
        agent: None,
        parent_agent: None,
    })
}

fn flat<'a>(run: &'a Run, path: &'a str, stream: &'a str, key: &'a str) -> SelectedFile<'a> {
    SelectedFile::kimi(
        kimi::WireInput {
            sessions_root: &run.0,
            relative_wire: Path::new(path),
            stream,
        },
        move |_, kind| {
            assert_eq!(kind, kimi::Kind::StepEnd);
            Some(independent(key))
        },
    )
}

fn pass(
    recent: &mut Recent<'_>,
    run: &Run,
    key: &str,
    mode: Pass,
    now: u64,
) -> agent_usage_monitor::sync::SourceReport {
    recent
        .sync_once(&mut [flat(run, FILE, "stream", key)], mode, || time(now))
        .kimi
}

#[test]
fn wake_restart_and_explicit_catchup_never_replay_speed_or_complete_an_old_fragment_as_live() {
    let run = Run::new();
    run.put(FILE, "");
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    pass(&mut recent, &run, "empty", Pass::CatchUp, 100);
    append(&run, FILE, &terminal(200, 50, Some(500)));
    pass(&mut recent, &run, "live", Pass::Follow, 300);
    assert_eq!(recent.summary(time(300), None).unwrap().median_tok_s, 100.0);
    recent.reset();
    assert_eq!(recent.summary(time(301), None), None);
    let torn = terminal(500, 40, Some(500));
    append(&run, FILE, torn.trim_end());
    let wake = pass(&mut recent, &run, "unread", Pass::Follow, 400);
    assert_eq!(wake.files[0].outcome, Outcome::AwaitingLine);
    append(&run, FILE, "\n");
    assert_eq!(
        pass(&mut recent, &run, "fragment", Pass::Follow, 600)
            .effects()
            .inserted,
        1
    );
    assert_eq!(recent.summary(time(600), None), None);
    append(&run, FILE, &terminal(700, 40, Some(500)));
    assert_eq!(
        pass(&mut recent, &run, "catchup", Pass::CatchUp, 800)
            .effects()
            .inserted,
        1
    );
    assert_eq!(recent.summary(time(800), None), None);
    drop(recent);
    drop(db);
    append(&run, FILE, &terminal(900, 20, Some(500)));
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    assert_eq!(
        pass(&mut recent, &run, "restart", Pass::Follow, 1_000)
            .effects()
            .inserted,
        1
    );
    assert_eq!(recent.summary(time(1_000), None), None);
    append(&run, FILE, &terminal(1_100, 30, Some(500)));
    pass(&mut recent, &run, "new", Pass::Follow, 1_200);
    assert_eq!(
        recent.summary(time(1_200), None).unwrap().median_tok_s,
        60.0
    );
    assert_eq!(db.events_between(EPOCH, EPOCH + 1_201).unwrap().len(), 5);
}

#[test]
fn a_replacement_cannot_inherit_an_empty_files_follow_permission_even_at_offset_zero() {
    let run = Run::new();
    run.put(FILE, "");
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    pass(&mut recent, &run, "empty", Pass::Follow, 100);
    fs::rename(run.0.join(FILE), run.0.join("old")).unwrap();
    run.put(FILE, &terminal(200, 50, Some(500)));
    let replaced = pass(&mut recent, &run, "replacement", Pass::Follow, 300);
    assert_eq!(replaced.effects().inserted, 1);
    assert_eq!(recent.summary(time(300), None), None);
    append(&run, FILE, &terminal(400, 20, Some(1_000)));
    pass(&mut recent, &run, "after", Pass::Follow, 500);
    assert_eq!(recent.summary(time(500), None).unwrap().median_tok_s, 20.0);
}

#[test]
fn a_failed_second_batch_does_not_publish_its_prefix_or_hide_a_healthy_sibling() {
    let run = Run::new();
    let sibling = "other/wire.jsonl";
    run.put(FILE, "");
    run.put(sibling, "");
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    let mut files = [
        flat(&run, FILE, "primary", "booked"),
        flat(&run, sibling, "other", "healthy"),
    ];
    let first = recent.sync_once(&mut files, Pass::CatchUp, || time(100));
    let prefix = format!(
        "{}{}",
        terminal(250, 30, Some(100)),
        "{\"type\":\"step.start\"}\n".repeat(255)
    );
    append(&run, FILE, &format!("{prefix}{}", row(NESTED, 2)));
    append(&run, sibling, &terminal(200, 25, Some(1_000)));
    let report = recent.sync_once(&mut files, Pass::Follow, || time(300));
    assert_eq!(report.kimi.status(), Status::Incomplete);
    assert_eq!(report.kimi.last_success_ms, first.kimi.last_success_ms);
    assert_eq!(report.kimi.files[0].confirmed_lines, 256);
    assert_eq!(
        report.kimi.files[0].outcome,
        Outcome::Failed(Failure::RecordRejected {
            offset: prefix.len() as u64
        })
    );
    assert_eq!(db.cursor("kimi", "primary").unwrap(), prefix.len() as u64);
    assert_eq!(report.kimi.effects().inserted, 2);
    let summary = recent.summary(time(300), None).unwrap();
    assert_eq!((summary.samples, summary.median_tok_s), (1, 25.0));
    run.put(FILE, &format!("{prefix}{}", terminal(350, 80, Some(100))));
    let retry = recent.sync_once(
        &mut [flat(&run, FILE, "primary", "repaired")],
        Pass::Follow,
        || time(400),
    );
    assert_eq!(retry.kimi.effects().inserted, 1);
    assert_eq!(recent.summary(time(400), None), Some(summary));
    assert_eq!(db.events_between(EPOCH, EPOCH + 401).unwrap().len(), 3);
}

fn deliver(
    recent: &mut Recent<'_>,
    run: &Run,
    events: &[(&str, String)],
    now: u64,
) -> agent_usage_monitor::sync::SourceReport {
    let mut offset = fs::metadata(run.0.join(FILE)).unwrap().len();
    let mut keys = std::collections::BTreeMap::new();
    for (key, line) in events {
        keys.insert(offset, *key);
        append(run, FILE, line);
        offset += line.len() as u64;
    }
    let selection = SelectedFile::kimi(
        kimi::WireInput {
            sessions_root: &run.0,
            relative_wire: Path::new(FILE),
            stream: "stream",
        },
        |at, _| Some(independent(keys[&at])),
    );
    recent
        .sync_once(&mut [selection], Pass::Follow, || time(now))
        .kimi
}

#[test]
fn median_uses_generation_only_and_replay_and_model_correction_do_not_renew_it() {
    let run = Run::new();
    run.put(FILE, "");
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    pass(&mut recent, &run, "empty", Pass::CatchUp, 100);
    let a = terminal(2_000, 10, Some(1_000));
    let report = deliver(
        &mut recent,
        &run,
        &[
            ("a", a.clone()),
            ("c", terminal(6_000, 60, Some(1_000))),
            ("b", terminal(5_000, 90, Some(3_000))),
            ("d", terminal(7_000, 500, None)),
            ("e", terminal(8_000, 0, Some(500))),
            ("f", terminal(8_500, 500, Some(99))),
        ],
        9_000,
    );
    assert_eq!(report.effects().inserted, 6);
    let summary = recent.summary(time(9_000), None).unwrap();
    assert_eq!(summary.samples, 3);
    assert_eq!(summary.median_tok_s, 30.0);
    assert_eq!(summary.last_completed_ms, EPOCH + 6_000);
    let alias = "{\"type\":\"usage.record\",\"payload\":{\"model\":\"model-late\"}}\n";
    let replay = deliver(&mut recent, &run, &[("a", a), ("a", alias.into())], 10_000);
    assert_eq!(replay.effects().inserted, 0);
    assert_eq!(replay.effects().corrected, 1);
    assert_eq!(
        db.get("kimi", "a").unwrap().unwrap().raw_model.as_deref(),
        Some("model-late")
    );
    assert_eq!(recent.summary(time(10_000), None), Some(summary));
    let later = recent.summary(time(302_000), None).unwrap();
    assert_eq!((later.samples, later.median_tok_s), (2, 45.0));
    assert_eq!(recent.summary(time(306_000), None), None);
    assert_eq!(db.events_between(EPOCH, EPOCH + 306_000).unwrap().len(), 6);
}

#[test]
fn only_the_five_newest_eligible_source_times_count_across_passes() {
    let run = Run::new();
    run.put(FILE, "");
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    pass(&mut recent, &run, "start", Pass::CatchUp, 1_000);
    let report = deliver(
        &mut recent,
        &run,
        &[
            ("before", terminal(999, 90, Some(100))),
            ("boundary", terminal(1_000, 90, Some(100))),
            ("newest", terminal(7_000, 5, Some(100))),
            ("second", terminal(6_000, 40, Some(1000))),
            ("third", terminal(5_000, 30, Some(1000))),
            ("fourth", terminal(4_000, 20, Some(1000))),
            ("fifth", terminal(3_000, 10, Some(1000))),
            ("older", terminal(2_000, 5, Some(1000))),
            ("future", terminal(8_001, 10, Some(1000))),
        ],
        8_000,
    );
    assert_eq!(report.effects().inserted, 9);
    let summary = recent.summary(time(8_000), None).unwrap();
    assert_eq!((summary.samples, summary.median_tok_s), (5, 30.0));
    assert_eq!(summary.last_completed_ms, EPOCH + 7_000);
    deliver(
        &mut recent,
        &run,
        &[("later", terminal(9_000, 60, Some(1_000)))],
        10_000,
    );
    let newer = recent.summary(time(10_000), None).unwrap();
    assert_eq!((newer.samples, newer.median_tok_s), (5, 40.0));
    assert_eq!(newer.last_completed_ms, EPOCH + 9_000);
    assert_eq!(recent.summary(time(309_000), None), None);
    assert_eq!(db.events_between(EPOCH, EPOCH + 309_000).unwrap().len(), 10);
}

#[test]
fn cutoffs_and_clock_rollback_fail_closed_without_interrupting_history() {
    let run = Run::new();
    run.put(FILE, "");
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    pass(&mut recent, &run, "initial", Pass::CatchUp, 1_000);
    deliver(
        &mut recent,
        &run,
        &[
            ("old", terminal(999, 5, Some(100))),
            ("exact", terminal(1_000, 5, Some(100))),
        ],
        1_200,
    );
    assert_eq!(recent.summary(time(1_200), None), None);
    deliver(
        &mut recent,
        &run,
        &[("valid", terminal(1_300, 40, Some(1_000)))],
        1_500,
    );
    assert!(recent.summary(time(1_500), None).is_some());
    assert_eq!(
        recent.summary(time(1_400), None),
        None,
        "clock moved backwards"
    );
    assert_eq!(recent.summary(time(1_600), None), None);
    append(&run, FILE, &terminal(1_700, 80, Some(1_000)));
    pass(&mut recent, &run, "after-reset", Pass::Follow, 1_800);
    assert_eq!(recent.summary(time(1_800), None), None);
    append(&run, FILE, &terminal(1_900, 80, Some(1_000)));
    let mut clock = [time(2_000), time(1_950)].into_iter();
    let stored = recent.sync_once(
        &mut [flat(&run, FILE, "stream", "unstable")],
        Pass::Follow,
        || clock.next().unwrap(),
    );
    assert_eq!(stored.kimi.effects().inserted, 1);
    assert_eq!(recent.summary(time(2_100), None), None);
    assert_eq!(db.events_between(EPOCH, EPOCH + 2_101).unwrap().len(), 5);
}

#[test]
fn a_trailing_fragment_does_not_hide_the_new_complete_line_before_it_or_gain_eligibility() {
    let run = Run::new();
    run.put(FILE, "");
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    pass(&mut recent, &run, "empty", Pass::Follow, 100);
    let first = terminal(200, 10, Some(1_000));
    let tail = terminal(250, 40, Some(1_000));
    append(&run, FILE, &format!("{}{}", first, tail.trim_end()));
    let read = pass(&mut recent, &run, "whole", Pass::Follow, 300);
    assert_eq!(read.files[0].outcome, Outcome::AwaitingLine);
    assert_eq!(read.files[0].through, Some(first.len() as u64));
    let summary = recent.summary(time(300), None).unwrap();
    assert_eq!(summary.median_tok_s, 10.0);
    append(&run, FILE, "\n");
    let done = pass(&mut recent, &run, "fragment", Pass::Follow, 400);
    assert_eq!(done.effects().inserted, 1);
    assert_eq!(recent.summary(time(400), None), Some(summary));
}

#[test]
fn a_denied_write_never_supplies_timing_and_an_outside_sync_breaks_continuity() {
    let run = Run::new();
    run.put(FILE, "");
    drop(run.ledger());
    let db = Ledger::open_dashboard_readonly(&run.0.join("usage.sqlite3"))
        .unwrap()
        .unwrap();
    let mut recent = Recent::new(&db);
    pass(&mut recent, &run, "empty", Pass::CatchUp, 100);
    append(&run, FILE, &terminal(200, 30, Some(500)));
    let denied = pass(&mut recent, &run, "denied", Pass::Follow, 300);
    assert_eq!(
        denied.files[0].outcome,
        Outcome::Failed(Failure::LedgerReadOnly)
    );
    assert_eq!(recent.summary(time(300), None), None);
    assert_eq!(db.cursor("kimi", "stream").unwrap(), 0);
    drop(recent);
    drop(db);
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    assert_eq!(
        pass(&mut recent, &run, "denied", Pass::Follow, 400)
            .effects()
            .inserted,
        1
    );
    append(&run, FILE, &terminal(500, 40, Some(500)));
    let ordinary = sync_once(&db, &mut [flat(&run, FILE, "stream", "outside")]);
    assert_eq!(ordinary.kimi.effects().inserted, 1);
    append(&run, FILE, &terminal(600, 80, Some(500)));
    assert_eq!(
        pass(&mut recent, &run, "missed", Pass::Follow, 700)
            .effects()
            .inserted,
        1
    );
    assert_eq!(recent.summary(time(700), None), None);
    assert_eq!(db.events_between(EPOCH, EPOCH + 701).unwrap().len(), 3);
}
