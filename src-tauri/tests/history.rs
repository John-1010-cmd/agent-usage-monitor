use agent_usage_monitor::{
    kimi,
    ledger::Ledger,
    monitor::{HistoryRequest, Range, Scope, Tab, Tool},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

const JAN1: i64 = 1_735_689_600_000;

fn request() -> HistoryRequest {
    HistoryRequest {
        scope: Scope {
            range: Range::Today,
            zone: "UTC".into(),
            source: None,
            model: None,
        },
        tab: Tab::Usage,
        page: 1,
        snapshot: None,
    }
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let path = root.join(format!(
                "history-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn recorded_steps(dir: &Scratch, steps: &[(u64, Option<u64>)]) -> Ledger {
    let file = dir.0.join("usage.sqlite3");
    let db = Ledger::open(&file).unwrap();
    let mut wire = String::new();
    for (index, (output, generation)) in steps.iter().enumerate() {
        let timestamp = chrono::DateTime::from_timestamp_millis(JAN1 + 1000 * (index as i64 + 1))
            .unwrap()
            .to_rfc3339();
        let step = serde_json::json!({"type":"step.end","timestamp":timestamp,"payload":{
            "model":"alpha", "usage":{"output_tokens":output},"llmStreamDurationMs":generation,"totalDurationMs":20000,"timeToFirstTokenMs":250
        }});
        wire.push_str(&format!("{step}\n"));
    }
    let path = Path::new("session/wire.jsonl");
    fs::create_dir(dir.0.join("session")).unwrap();
    fs::write(dir.0.join(path), wire).unwrap();
    kimi::sync_file(
        &db,
        kimi::WireInput {
            sessions_root: &dir.0,
            relative_wire: path,
            stream: "stream",
        },
        |offset, kind| {
            assert_eq!(kind, kimi::Kind::StepEnd);
            Some(kimi::Binding::Independent(kimi::Identity {
                key: format!("private-step-{offset}"),
                session: "private-session".into(),
                agent: Some("private-worker".into()),
                parent_agent: None,
            }))
        },
    )
    .unwrap();
    drop(db);
    Ledger::open_dashboard_readonly(&file).unwrap().unwrap()
}

#[test]
fn historical_average_uses_160_over_five_stream_seconds() {
    let dir = Scratch::new();
    let db = recorded_steps(
        &dir,
        &[
            (10, Some(1000)),
            (90, Some(3000)),
            (60, Some(1000)),
            (800, None),
        ],
    );
    let mut req = request();
    req.scope.source = Some(Tool::Kimi);
    let view = db.history(&req, JAN1 + 10_000, "alpha").unwrap();
    assert_eq!(view.summary.average_tok_s, Some(32.0));
    assert_eq!(view.summary.speed_samples, 3);
    assert!(!view.summary.estimated);
    assert_eq!(view.summary.records, 4);
    assert_eq!(view.summary.output.as_deref(), Some("960"));
}

use agent_usage_monitor::{dashboard::ReadError, ledger::history::bounds};
fn ms(iso: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(iso)
        .unwrap()
        .timestamp_millis()
}
fn custom(start: &str, end: Option<&str>) -> Range {
    Range::Custom {
        start: start.into(),
        end: end.map(String::from),
    }
}

#[test]
fn presets_are_local_calendar_days_except_for_rolling_24h() {
    let now = ms("2025-11-03T04:30:00Z");
    let mut scope = request().scope;
    scope.zone = "America/New_York".into();
    for (range, expected) in [
        (Range::Today, "2025-11-02T04:00:00Z"),
        (Range::Last24h, "2025-11-02T04:30:00Z"),
        (Range::Days { days: 7 }, "2025-10-27T04:00:00Z"),
        (Range::Days { days: 14 }, "2025-10-20T04:00:00Z"),
        (Range::Days { days: 30 }, "2025-10-04T04:00:00Z"),
        (custom("2025-11-02T03:10", None), "2025-11-02T08:10:00Z"),
    ] {
        scope.range = range;
        assert_eq!(bounds(&scope, now), Ok((ms(expected), now)));
    }
    scope.range = custom(
        "2025-11-02T01:30:00-04:00",
        Some("2025-11-02T01:30:00-05:00"),
    );
    assert_eq!(
        bounds(&scope, now),
        Ok((ms("2025-11-02T05:30:00Z"), ms("2025-11-02T06:30:00Z")))
    );
    scope.zone = "Asia/Shanghai".into();
    scope.range = custom("2025-05-01T00:00", Some("2025-05-02T00:00"));
    assert_eq!(
        bounds(&scope, now),
        Ok((ms("2025-04-30T16:00:00Z"), ms("2025-05-01T16:00:00Z")))
    );
}

#[test]
fn invalid_zone_gap_fold_or_malformed_interval_is_rejected() {
    let mut scope = request().scope;
    scope.zone = "America/New_York".into();
    let now = ms("2025-11-03T04:30:00Z");
    for range in [
        Range::Days { days: 8 },
        custom("2025-03-09T02:30", None),
        custom("2025-11-02T01:30", None),
        custom("2025-11-02T01:30:00", None),
        custom("2025-02-29T00:00", None),
        custom("2025-01-01T00:00", Some("2024-01-01T00:00")),
        custom("2025-03-09 05:01:00Z", None),
    ] {
        scope.range = range;
        assert_eq!(
            bounds(&scope, now),
            Err(ReadError::InvalidRequest),
            "{:?}",
            scope.range
        );
    }
    scope.range = custom("2025-03-09T05:01:00.0001Z", None);
    assert_eq!(
        bounds(&scope, now),
        Ok((ms("2025-03-09T05:01:00.001Z"), now))
    );
    scope.zone = "../UTC".into();
    scope.range = Range::Today;
    assert_eq!(bounds(&scope, now), Err(ReadError::InvalidRequest));
    scope.zone = "UTC".into();
    assert_eq!(bounds(&scope, i64::MIN), Err(ReadError::InvalidRequest));
}

use agent_usage_monitor::{
    ledger::{Batch, Candidate},
    pricing::Tokens,
};
fn db() -> Ledger {
    Ledger::open(":memory:").unwrap()
}
fn append(db: &Ledger, source: &str, events: &[Candidate]) {
    let stream = "test";
    let from = db.cursor(source, stream).unwrap();
    db.commit(Batch {
        source,
        stream,
        from,
        through: from + 1,
        events,
        states: &[],
    })
    .unwrap();
}
fn event(key: &str, time: i64, output: u64) -> Candidate {
    Candidate {
        key: key.into(),
        revision: 1,
        occurred_at_ms: Some(time),
        tokens: Tokens {
            output: Some(output),
            ..Tokens::default()
        },
        ..Candidate::default()
    }
}

#[test]
fn new_york_fold_preserves_distinct_hours_and_25_hour_day() {
    let db = db();
    let now = ms("2025-11-03T04:30:00Z");
    append(
        &db,
        "kimi",
        &[
            event("midnight", ms("2025-11-02T04:10:00Z"), 1),
            event("a", ms("2025-11-02T05:30:00Z"), 2),
            event("b", ms("2025-11-02T06:30:00Z"), 3),
        ],
    );
    let mut req = request();
    req.scope.zone = "America/New_York".into();
    req.scope.range = custom("2025-11-02T05:00:00Z", Some("2025-11-02T07:00:00Z"));
    let repeated = db.history(&req, now, "alpha").unwrap();
    assert!(repeated.hourly);
    assert_eq!(
        repeated
            .trend
            .iter()
            .map(|b| (b.start_ms, b.metrics.output.as_deref()))
            .collect::<Vec<_>>(),
        [
            (ms("2025-11-02T05:00:00Z"), Some("2")),
            (ms("2025-11-02T06:00:00Z"), Some("3"))
        ]
    );
    req.scope.range = Range::Today;
    let today = db.history(&req, now, "alpha").unwrap();
    assert!(!today.hourly);
    assert_eq!(today.trend.len(), 1);
    assert_eq!(today.trend[0].start_ms, ms("2025-11-02T04:00:00Z"));
    assert_eq!(today.trend[0].metrics, today.summary);
    assert_eq!(today.summary.records, 3);
    req.scope.range = Range::Last24h;
    let rolling = db.history(&req, now, "alpha").unwrap();
    assert!(rolling.hourly);
    assert_eq!(rolling.trend, repeated.trend);
}

use agent_usage_monitor::monitor::Model;
fn named(mut event: Candidate, name: &str) -> Candidate {
    event.raw_model = Some(name.into());
    event
}
fn model(source: Tool, name: Option<&str>) -> Model {
    Model {
        source,
        name: name.map(String::from),
    }
}

#[test]
fn candidates_follow_upstream_filters_and_model_keys_include_source() {
    let db = db();
    append(
        &db,
        "kimi",
        &[
            named(event("a", JAN1, 1), "x"),
            named(event("b", JAN1, 2), "y"),
            named(event("earlier", JAN1 - 1, 3), "expired"),
        ],
    );
    append(&db, "codex", &[named(event("a", JAN1, 4), "x")]);
    append(&db, "claude", &[event("a", JAN1, 8)]);
    let mut req = request();
    req.tab = Tab::Models;
    let all = db.history(&req, JAN1 + 1, "a").unwrap();
    assert_eq!(all.summary.output.as_deref(), Some("15"));
    assert_eq!(all.groups.len(), 4);
    assert_eq!(
        all.models,
        vec![
            model(Tool::Kimi, Some("x")),
            model(Tool::Kimi, Some("y")),
            model(Tool::Codex, Some("x")),
            model(Tool::Claude, None)
        ]
    );
    for key in &all.models {
        req.scope.model = Some(key.clone());
        let selected = db.history(&req, JAN1 + 1, "a").unwrap();
        assert_eq!(selected.models, all.models);
        assert_eq!(selected.sources, [Tool::Kimi, Tool::Codex, Tool::Claude]);
        assert_eq!(selected.groups.len(), 1);
        assert_eq!(selected.groups[0].source, key.source);
        assert_eq!(selected.groups[0].raw_model, key.name);
        assert_eq!(selected.groups[0].metrics, selected.summary);
        assert!(all.groups.contains(&selected.groups[0]));
    }
    req.tab = Tab::Sources;
    req.scope.model = None;
    let sources = db.history(&req, JAN1 + 1, "a").unwrap();
    assert_eq!(sources.groups.len(), 3);
    assert_eq!(sources.groups[0].metrics.output.as_deref(), Some("3"));
    req.scope.source = Some(Tool::Kimi);
    let kimi = db.history(&req, JAN1 + 1, "a").unwrap();
    assert_eq!(kimi.sources, all.sources);
    assert_eq!(kimi.models, all.models[..2]);
    assert_eq!(kimi.summary, sources.groups[0].metrics);
}

use agent_usage_monitor::pricing::Price;
fn quote(rates: [&str; 4]) -> Price {
    Price {
        version: "v1".into(),
        price_key: "pricing-only".into(),
        rates: rates.map(String::from),
        multiplier: "1".into(),
    }
}

#[test]
fn only_known_counts_and_exact_estimates_reach_all_rollups() {
    let db = db();
    let mut full = event("priced", JAN1, 20);
    full.tokens.total_input = Some(550);
    full.tokens.cache_read = Some(400);
    full.tokens.cache_write = Some(50);
    full.price = Some(quote(["2", "0.2", "2.5", "10"]));
    let mut tiny = event("tiny", JAN1, 1);
    tiny.tokens.new_input = Some(0);
    tiny.tokens.cache_read = Some(0);
    tiny.tokens.cache_write = Some(0);
    tiny.price = Some(quote(["0", "0", "0", "0.000000000000000001"]));
    let mut free = tiny.clone();
    free.key = "free".into();
    free.price = Some(quote(["0"; 4]));
    append(
        &db,
        "claude",
        &[full, tiny, free, event("partial", JAN1, 7)],
    );
    let mut req = request();
    req.tab = Tab::Sources;
    let view = db.history(&req, JAN1 + 1, "alpha").unwrap();
    let m = &view.summary;
    assert_eq!(m.known_tokens.as_deref(), Some("579"));
    assert_eq!(m.new_input.as_deref(), Some("100"));
    assert_eq!(m.cache_write.as_deref(), Some("50"));
    assert_eq!(m.cache_read.as_deref(), Some("400"));
    assert_eq!(m.output.as_deref(), Some("29"));
    assert_eq!(m.incomplete_token_records, 1);
    assert_eq!(m.priced_records, 3);
    assert_eq!(
        m.known_cost_usd.as_deref(),
        Some("0.000605000000000000000001")
    );
    assert_eq!(m.hit.samples, 1);
    assert_eq!(m.hit.read, "400");
    assert_eq!(m.hit.input, "550");
    assert_eq!(&view.trend[0].metrics, m);
    assert_eq!(&view.groups[0].metrics, m);
}

#[test]
fn kimi_hit_rate_is_the_intersection_of_scope_and_recent_five_minutes() {
    let db = db();
    let now = JAN1 + 12 * 3600000;
    let sample = |key, minutes: i64, read, name: &str| {
        let mut e = named(event(key, now - minutes * 60000, 1), name);
        e.tokens.total_input = Some(10);
        e.tokens.cache_read = Some(read);
        e
    };
    append(
        &db,
        "kimi",
        &[
            sample("matched", 2, 8, "x"),
            sample("earlier", 4, 1, "x"),
            sample("other", 1, 0, "y"),
            sample("end", 0, 0, "x"),
            sample("old", 6, 0, "x"),
        ],
    );
    append(&db, "codex", &[sample("matched", 2, 0, "x")]);
    let mut req = request();
    req.scope.model = Some(model(Tool::Kimi, Some("x")));
    req.scope.range = custom("2025-01-01T11:57", None);
    let recent = db.history(&req, now, "a").unwrap();
    assert_eq!(recent.kimi_five_minutes, Some(recent.summary.hit.clone()));
    assert_eq!(recent.summary.hit.percent, Some(80.));
    req.scope.range = Range::Today;
    let day = db.history(&req, now, "a").unwrap();
    assert_eq!(day.kimi_five_minutes.unwrap().percent, Some(45.));
    assert_eq!(day.summary.hit.percent, Some(30.));
    req.scope.model = Some(model(Tool::Codex, Some("x")));
    assert_eq!(db.history(&req, now, "a").unwrap().kimi_five_minutes, None);
    req.scope.model = None;
    req.scope.source = Some(Tool::Kimi);
    req.scope.range = custom("2025-01-01T11:57", Some("2025-01-01T12:00"));
    assert_eq!(db.history(&req, now, "a").unwrap().kimi_five_minutes, None);
}

#[test]
fn details_keep_safe_marks_and_short_measurements_separate_from_eligible_speed() {
    let dir = Scratch::new();
    let db = recorded_steps(&dir, &[(11, Some(99)), (0, Some(200)), (4, None)]);
    let view = db.history(&request(), JAN1 + 10000, "a").unwrap();
    assert_eq!(view.summary.average_tok_s, None);
    assert_eq!(view.rows.len(), 3);
    let row = &view.rows[2];
    assert_eq!(row.generation_ms.as_deref(), Some("99"));
    assert_eq!(row.known_tokens.as_deref(), Some("11"));
    assert!(!row.tokens_complete);
    assert!(row.agent_mark.is_some() && row.session_mark.is_some());
    assert_eq!(row.agent_mark, view.rows[0].agent_mark);
    assert_eq!(view.rows[0].generation_ms, None);
    assert_eq!(view.rows[1].output.as_deref(), Some("0"));
    assert_eq!(row.cache_write, None);
    assert!(!serde_json::to_string(&view).unwrap().contains("private-"));
}

#[test]
fn freeze_same_key_across_pages_tabs_and_appends_until_corrected_or_replaced() {
    let db = db();
    let mut req = request();
    let newer: Vec<_> = (1..=19)
        .map(|i| event(&format!("k{i}"), JAN1 + i, 1))
        .collect();
    append(&db, "kimi", &newer);
    for source in ["kimi", "codex", "claude"] {
        append(&db, source, &[event("same", JAN1, 10)]);
    }
    let first = db.history(&req, JAN1 + 100, "a").unwrap();
    assert_eq!(first.page_count, 2);
    assert_eq!(first.rows.len(), 20);
    assert_eq!(first.rows[19].source, Tool::Claude);
    assert_eq!(first.summary.output.as_deref(), Some("49"));
    assert_eq!(first.snapshot.watermark, "22");
    req.snapshot = Some(first.snapshot.clone());
    req.page = 2;
    append(
        &db,
        "kimi",
        &[
            event("new", JAN1 + 50, 100),
            named(event("late", JAN1, 200), "late"),
        ],
    );
    let second = db.history(&req, JAN1 + 200, "a").unwrap();
    assert_eq!(
        second.rows.iter().map(|r| r.source).collect::<Vec<_>>(),
        [Tool::Codex, Tool::Kimi]
    );
    assert_eq!(
        first
            .rows
            .iter()
            .chain(&second.rows)
            .map(|r| &r.id)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        22
    );
    assert_eq!(second.summary, first.summary);
    req.page = 1;
    assert_eq!(db.history(&req, JAN1 + 200, "a").unwrap(), first);
    for tab in [Tab::Sources, Tab::Models] {
        req.tab = tab;
        let view = db.history(&req, JAN1 + 200, "a").unwrap();
        assert_eq!(view.summary, first.summary);
        assert_eq!(view.trend, first.trend);
        assert_eq!(view.models, first.models);
        assert_eq!(view.snapshot, first.snapshot);
        assert_eq!(
            view.groups.iter().map(|g| g.metrics.records).sum::<u32>(),
            22
        );
        assert!(view.rows.is_empty());
    }
    assert_eq!(
        db.history(&request(), JAN1 + 200, "a")
            .unwrap()
            .summary
            .output
            .as_deref(),
        Some("349")
    );
    assert_eq!(
        db.history(&req, JAN1 + 200, "b"),
        Err(ReadError::SnapshotExpired)
    );
    append(
        &db,
        "claude",
        &[Candidate {
            revision: 2,
            ..event("same", JAN1, 11)
        }],
    );
    assert_eq!(
        db.history(&req, JAN1 + 200, "a"),
        Err(ReadError::SnapshotExpired)
    );
}

#[test]
fn replacing_ledger_with_equal_counters_or_editing_a_token_expires_the_view() {
    let first = db();
    let other = db();
    append(&first, "codex", &[event("one", JAN1, 1)]);
    append(&other, "codex", &[event("one", JAN1, 2)]);
    let mut req = request();
    let snapshot = first.history(&req, JAN1 + 100, "a").unwrap().snapshot;
    req.snapshot = Some(snapshot.clone());
    assert_eq!(
        other.history(&req, JAN1 + 200, "a"),
        Err(ReadError::SnapshotExpired)
    );
    assert_eq!(snapshot.digest.len(), 64);
    req.snapshot.as_mut().unwrap().watermark = "0".into();
    assert_eq!(
        first.history(&req, JAN1 + 200, "a"),
        Err(ReadError::SnapshotExpired)
    );
    req.snapshot = Some(snapshot);
    req.scope.source = Some(Tool::Codex);
    assert_eq!(
        first.history(&req, JAN1 + 200, "a"),
        Err(ReadError::InvalidRequest)
    );
}

#[test]
fn shanghai_midnight_preserves_frozen_second_page_and_excludes_untrusted_time() {
    let db = db();
    let start = ms("2025-04-30T16:00:00Z");
    let end = ms("2025-05-01T16:00:00Z");
    let mut events: Vec<_> = (1..=38)
        .map(|i| event(&format!("day-{i}"), start + 36000000 + i, 1))
        .collect();
    events.extend([
        event("start", start, 1),
        event("last", end - 120000, 1),
        event("next", end, 100),
        Candidate {
            occurred_at_ms: None,
            ..event("unknown", start, 200)
        },
    ]);
    append(&db, "kimi", &events);
    let mut req = request();
    req.scope.zone = "Asia/Shanghai".into();
    let first = db.history(&req, end - 60000, "a").unwrap();
    assert_eq!(first.summary.records, 40);
    assert_eq!(first.snapshot.start_ms, start);
    assert_eq!(first.snapshot.end_ms, end - 60000);
    assert_eq!(first.trend.len(), 3);
    req.snapshot = Some(first.snapshot.clone());
    req.page = 2;
    let second = db.history(&req, end + 60000, "a").unwrap();
    assert_eq!(second.snapshot, first.snapshot);
    assert_eq!(second.rows[19].occurred_at_ms, start);
    assert_eq!(second.trend, first.trend);
    req.snapshot = None;
    req.page = 1;
    let latest = db.history(&req, end + 60000, "a").unwrap();
    assert_eq!(latest.snapshot.start_ms, end);
    assert_eq!(latest.summary.records, 1);
    assert_eq!(latest.summary.output.as_deref(), Some("100"));
    req.scope.range = custom("2025-05-01T00:00", Some("2025-05-02T00:00"));
    assert_eq!(
        db.history(&req, end + 60000, "a").unwrap().summary,
        first.summary
    );
}

#[test]
fn fallback_agent_has_a_mark_but_turn_time_is_not_step_generation() {
    let dir = Scratch::new();
    let db = db();
    fs::create_dir(dir.0.join("session")).unwrap();
    fs::write(dir.0.join("session/wire.jsonl"),"{\"type\":\"turn\",\"timestamp\":\"2025-01-01T00:00:01Z\",\"payload\":{\"usage\":{\"output_tokens\":30},\"llmStreamDurationMs\":1000}}\n").unwrap();
    kimi::sync_file(
        &db,
        kimi::WireInput {
            sessions_root: &dir.0,
            relative_wire: Path::new("session/wire.jsonl"),
            stream: "turn",
        },
        |_, _| {
            Some(kimi::Binding::Fallback(kimi::Identity {
                key: "private-turn".into(),
                session: "private-session".into(),
                agent: Some("private-parent".into()),
                parent_agent: None,
            }))
        },
    )
    .unwrap();
    let view = db.history(&request(), JAN1 + 2000, "a").unwrap();
    assert_eq!(view.summary.average_tok_s, None);
    assert_eq!(view.rows[0].generation_ms, None);
    assert!(view.rows[0].agent_mark.is_some());
    assert!(!serde_json::to_string(&view).unwrap().contains("private-"));
}

#[test]
fn missing_counts_remain_unknown_but_reported_zero_is_known() {
    let db = db();
    let mut req = request();
    let empty = db.history(&req, JAN1 + 1, "alpha").unwrap();
    assert_eq!(empty.page_count, 1);
    assert!(empty.trend.is_empty());
    assert_eq!(empty.summary.known_tokens, None);
    assert_eq!(empty.kimi_five_minutes.unwrap().percent, None);
    let hidden = "/private-project/model";
    append(
        &db,
        "claude",
        &[named(
            Candidate {
                tokens: Tokens::default(),
                ..event("unknown", JAN1, 2)
            },
            hidden,
        )],
    );
    let unknown = db.history(&req, JAN1 + 1, "alpha").unwrap();
    assert_eq!(unknown.summary.known_tokens, None);
    assert!(serde_json::to_value(&unknown).unwrap()["rows"][0]["knownTokens"].is_null());
    assert_eq!(unknown.summary.incomplete_token_records, 1);
    assert_eq!(unknown.summary.output, None);
    assert_eq!(unknown.models, [model(Tool::Claude, None)]);
    assert!(!serde_json::to_string(&unknown).unwrap().contains(hidden));
    append(&db, "claude", &[event("zero", JAN1, 0)]);
    let zero = db.history(&req, JAN1 + 1, "alpha").unwrap();
    assert_eq!(zero.summary.output.as_deref(), Some("0"));
    assert_eq!(zero.summary.known_cost_usd, None);
    req.page = 0;
    assert_eq!(
        db.history(&req, JAN1 + 1, "alpha"),
        Err(ReadError::InvalidRequest)
    );
}

#[test]
fn models_have_their_own_page_count_under_the_same_snapshot() {
    let db = db();
    let events: Vec<_> = (1..=21)
        .map(|i| named(event(&i.to_string(), JAN1, 1), &format!("m-{i:02}")))
        .collect();
    append(&db, "codex", &events);
    let mut req = request();
    req.tab = Tab::Models;
    let first = db.history(&req, JAN1 + 1, "a").unwrap();
    assert_eq!(first.groups.len(), 20);
    assert_eq!(first.page_count, 2);
    req.snapshot = Some(first.snapshot);
    req.page = 2;
    let second = db.history(&req, JAN1 + 1, "a").unwrap();
    assert_eq!(second.groups.len(), 1);
    assert_eq!(second.groups[0].raw_model.as_deref(), Some("m-21"));
    assert_eq!(second.summary, first.summary);
    req.tab = Tab::Sources;
    assert_eq!(
        db.history(&req, JAN1 + 1, "a"),
        Err(ReadError::InvalidRequest)
    );
}

#[test]
fn large_history_replays_all_distinct_counts_and_checks_even_unselected_rows() {
    let original = db();
    let restored = db();
    let events: Vec<_> = (1..=600)
        .map(|i| event(&format!("k{i}"), JAN1 + i, i as u64))
        .collect();
    for (ledger, suffix) in [(&original, "a"), (&restored, "b")] {
        append(ledger, "codex", &events);
        append(
            ledger,
            "kimi",
            &[Candidate {
                session: Some(format!("{}{suffix}", "x".repeat(5000))),
                ..event("earliest", JAN1, 42)
            }],
        );
    }
    let mut req = request();
    req.scope.source = Some(Tool::Codex);
    let first = original.history(&req, JAN1 + 1000, "a").unwrap();
    assert_eq!(first.summary.output.as_deref(), Some("180300"));
    req.snapshot = Some(first.snapshot);
    req.page = 30;
    let last = original.history(&req, JAN1 + 2000, "a").unwrap();
    assert_eq!(last.summary, first.summary);
    assert_eq!(last.rows[19].output.as_deref(), Some("1"));
    assert_eq!(
        restored.history(&req, JAN1 + 2000, "a"),
        Err(ReadError::SnapshotExpired)
    );
}
