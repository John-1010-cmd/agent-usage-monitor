#![cfg(all(debug_assertions, target_os = "macos"))]
use agent_usage_monitor::{
    alpha::{AlphaHome, Runtime},
    monitor::{HistoryRequest, Phase, Range, Scope, Tab, Tool},
};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        let work = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work");
        fs::create_dir_all(&work).unwrap();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = work.join(format!(
            "alpha-runtime-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        for dir in [
            "home",
            "data",
            "tmp",
            "kimi/sessions/wm_x/session_y/agents/a",
            "codex/sessions/2025/01/01",
        ] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(root.join(dir))
                .unwrap();
        }
        Self(root)
    }
    fn start(&self, clock: &Arc<AtomicI64>) -> Runtime {
        let clock = Arc::clone(clock);
        self.start_with(
            move || clock.load(Ordering::Acquire),
            Duration::from_millis(25),
        )
    }
    fn start_with(
        &self,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
        interval: Duration,
    ) -> Runtime {
        let home = self.0.join("home");
        let isolated = AlphaHome::claim(&self.0, &home, &home, &self.0.join("tmp")).unwrap();
        Runtime::start(isolated, clock, interval).unwrap()
    }
    fn append(&self, source: Tool, record: &Value) {
        let file = if source == Tool::Kimi {
            "kimi/sessions/wm_x/session_y/agents/a/wire.jsonl"
        } else {
            "codex/sessions/2025/01/01/rollout-x.jsonl"
        };
        let mut out = OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.0.join(file))
            .unwrap();
        out.write_all(format!("{record}\n").as_bytes()).unwrap();
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[track_caller]
fn until(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "desktop state did not converge"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_leftover_or_an_unwritable_scratch_directory_does_not_block_history() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let clock = Arc::new(AtomicI64::new(data["epochMs"].as_i64().unwrap() + 4500));
    run.append(Tool::Kimi, &data["end"][0]);
    let request = HistoryRequest {
        scope: Scope {
            range: Range::Today,
            zone: "UTC".into(),
            source: None,
            model: None,
        },
        page: 1,
        tab: Tab::Usage,
        snapshot: None,
    };
    let tmp = run.0.join("tmp");
    let leftover = tmp.join("live-replay");
    fs::write(&leftover, "untouched").unwrap();
    let app = run.start(&clock);
    until(|| app.history(&request).unwrap().summary.records == 1);
    drop(app);
    let sentinel = run.0.join("sentinel");
    fs::rename(&leftover, &sentinel).unwrap();
    symlink(&sentinel, &leftover).unwrap();
    for mode in [0o700, 0o500] {
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode)).unwrap();
        let app = run.start(&clock);
        assert_eq!(app.history(&request).unwrap().summary.records, 1);
        assert!(leftover.is_symlink());
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "untouched");
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 1);
    }
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn only_followed_events_light_up_the_dashboard_and_restart_replays_neither_bill_nor_speed() {
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let base = data["epochMs"].as_i64().unwrap();
    let clock = Arc::new(AtomicI64::new(base + 500));
    run.append(Tool::Codex, &data["header"]);
    fs::File::create(
        run.0
            .join("kimi/sessions/wm_x/session_y/agents/a/wire.jsonl"),
    )
    .unwrap();
    let request = HistoryRequest {
        scope: Scope {
            range: Range::Today,
            zone: "UTC".into(),
            source: None,
            model: None,
        },
        page: 1,
        tab: Tab::Usage,
        snapshot: None,
    };
    let app = run.start(&clock);
    until(|| {
        [Tool::Kimi, Tool::Codex].iter().all(|tool| {
            app.collection()
                .unwrap()
                .sources
                .iter()
                .any(|s| s.source == *tool && s.phase == Phase::Following)
        })
    });
    let version = app.collection().unwrap().version;
    for (batch, time) in [("first", 1500), ("second", 3500), ("end", 4500)] {
        clock.store(base + time, Ordering::Release);
        for (idx, row) in data[batch].as_array().unwrap().iter().enumerate() {
            run.append(if idx == 2 { Tool::Codex } else { Tool::Kimi }, row);
        }
        let live = || app.live(&request.scope).unwrap().active;
        match batch {
            "first" => until(|| live().len() == 3),
            "second" => until(|| {
                live().iter().map(|row| row.tok_s).collect::<Vec<_>>()
                    == [Some(60.), Some(40.), Some(45.)]
            }),
            _ => until(|| live().is_empty() && app.collection().unwrap().version != version),
        }
    }
    let history = app.history(&request).unwrap();
    assert_eq!(history.summary.records, 3);
    assert_eq!(history.summary.output.as_deref(), Some("290"));
    assert!(history.summary.average_tok_s.is_none());
    clock.store(base + 9500, Ordering::Release);
    for row in data["speed"].as_array().unwrap() {
        run.append(Tool::Kimi, row);
    }
    until(|| {
        app.live(&request.scope)
            .unwrap()
            .recent
            .is_some_and(|s| s.samples == 3 && s.median_tok_s == 30.)
    });
    let rows = app.history(&request).unwrap();
    assert_eq!(rows.summary.average_tok_s, Some(32.));
    assert_eq!(rows.summary.speed_samples, 3);
    drop(app);
    let app = run.start(&clock);
    until(|| {
        app.collection()
            .unwrap()
            .sources
            .iter()
            .any(|s| s.source == Tool::Kimi && s.phase == Phase::Following)
    });
    assert_eq!(app.history(&request).unwrap().rows, rows.rows);
    assert!(app.live(&request.scope).unwrap().recent.is_none());
    assert!(app.live(&request.scope).unwrap().active.is_empty());
}

#[test]
fn terminal_completed_after_a_torn_line_still_retires_the_active_response() {
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let base = data["epochMs"].as_i64().unwrap();
    let clock = Arc::new(AtomicI64::new(base + 500));
    let mut file = OpenOptions::new()
        .create_new(true)
        .append(true)
        .open(
            run.0
                .join("kimi/sessions/wm_x/session_y/agents/a/wire.jsonl"),
        )
        .unwrap();
    let app = run.start(&clock);
    let following = |phase| {
        app.collection()
            .unwrap()
            .sources
            .iter()
            .any(|s| s.source == Tool::Kimi && s.phase == phase)
    };
    let scope = Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    };
    until(|| following(Phase::Following));
    clock.store(base + 1500, Ordering::Release);
    run.append(Tool::Kimi, &data["first"][0]);
    until(|| app.live(&scope).unwrap().active.len() == 1);
    clock.store(base + 4500, Ordering::Release);
    let mut terminal = data["end"][0].clone();
    terminal["payload"]["llmStreamDurationMs"] = 2000.into();
    write!(file, "{terminal}").unwrap();
    until(|| following(Phase::Partial));
    assert_eq!(app.live(&scope).unwrap().active.len(), 1);
    writeln!(file).unwrap();
    until(|| following(Phase::Following) && app.collection().unwrap().version != "0");
    assert!(app.live(&scope).unwrap().active.is_empty());
    assert!(app.live(&scope).unwrap().recent.is_none());
}

#[test]
fn an_already_booked_terminal_cannot_be_revived_by_delayed_counts_after_restart() {
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let base = data["epochMs"].as_i64().unwrap();
    let clock = Arc::new(AtomicI64::new(base + 4500));
    let scope = Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    };
    run.append(Tool::Kimi, &data["end"][0]);
    let app = run.start(&clock);
    until(|| app.collection().unwrap().version != "0");
    drop(app);
    let app = run.start(&clock);
    let synced = |at| {
        app.collection().unwrap().sources.iter().any(|s| {
            s.source == Tool::Kimi
                && s.phase == Phase::Following
                && s.last_success_ms == Some(base + at)
        })
    };
    clock.store(base + 4600, Ordering::Release);
    until(|| synced(4600));
    for i in 0..2 {
        run.append(Tool::Kimi, &data["first"][i]);
    }
    clock.store(base + 4700, Ordering::Release);
    until(|| synced(4700));
    let live = app.live(&scope).unwrap();
    assert_eq!(live.active.len(), 1);
    assert_eq!(live.active[0].tok_s, None);
    let mut terminal = data["end"][1].clone();
    terminal.as_object_mut().unwrap().remove("timestamp");
    run.append(Tool::Kimi, &terminal);
    until(|| app.collection().unwrap().version != "0");
    assert!(app.live(&scope).unwrap().active.is_empty());
}

#[test]
fn append_between_timer_tick_and_discovery_does_not_consume_a_future_count() {
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let base = data["epochMs"].as_i64().unwrap();
    let path = run
        .0
        .join("kimi/sessions/wm_x/session_y/agents/a/wire.jsonl");
    fs::File::create(&path).unwrap();
    let home = run.0.join("home");
    let isolated = AlphaHome::claim(&run.0, &home, &home, &run.0.join("tmp")).unwrap();
    let clock = Arc::new(AtomicI64::new(base + 500));
    let tick = clock.clone();
    let app = Runtime::start(
        isolated,
        move || {
            let time = tick.load(Ordering::Acquire);
            if time == base + 900
                && tick
                    .compare_exchange(time, base + 1500, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let mut file = OpenOptions::new().append(true).open(&path).unwrap();
                writeln!(file, "{}", data["first"][0]).unwrap();
            }
            time
        },
        Duration::from_millis(25),
    )
    .unwrap();
    let completed = |at| {
        app.collection()
            .unwrap()
            .sources
            .iter()
            .any(|s| s.phase == Phase::Following && s.last_success_ms == Some(base + at))
    };
    until(|| completed(500));
    clock.store(base + 900, Ordering::Release);
    until(|| completed(1500));
    let scope = Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    };
    assert_eq!(app.live(&scope).unwrap().active.len(), 1);
}

#[test]
fn price_reload_precedes_ingest_preserves_old_estimates_and_survives_a_bad_restart() {
    use agent_usage_monitor::monitor::Prices;
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let clock = Arc::new(AtomicI64::new(data["epochMs"].as_i64().unwrap() + 30_000));
    let request = HistoryRequest {
        scope: Scope {
            range: Range::Today,
            zone: "UTC".into(),
            source: Some(Tool::Kimi),
            model: None,
        },
        page: 1,
        tab: Tab::Usage,
        snapshot: None,
    };
    let file = run.0.join("data/model-pricing.json");
    let update = |text: &str| {
        let tmp = run.0.join("data/test-pricing.tmp");
        fs::write(&tmp, text).unwrap();
        fs::rename(tmp, &file).unwrap();
    };
    let append = |id: &str| {
        let mut event = data["end"][0].clone();
        event["alpha"]["response"] = Value::from(id);
        event["payload"]["usage"] = serde_json::json!({"new_input_tokens":0,"cache_read_tokens":0,"cache_write_tokens":0,"output_tokens":100});
        run.append(Tool::Kimi, &event);
    };
    let wait = |app: &Runtime, price: Prices, count: u32| {
        until(|| {
            app.collection().unwrap().prices == Some(price)
                && app.history(&request).unwrap().summary.records == count
        });
        app.history(&request).unwrap().summary
    };
    update(r#"{"entries":[{"source":"kimi","model":"alpha","rates":["0","0","0","20"]}]}"#);
    append("first");
    let app = run.start(&clock);
    assert_eq!(
        wait(&app, Prices::Local, 1).known_cost_usd.as_deref(),
        Some("0.002")
    );
    update("{");
    wait(&app, Prices::Retained, 1);
    update(r#"{"entries":[],"multipliers":{"kimi":"3"}}"#);
    wait(&app, Prices::Local, 1);
    append("second");
    assert_eq!(
        wait(&app, Prices::Local, 2).known_cost_usd.as_deref(),
        Some("0.005")
    );
    update("{");
    wait(&app, Prices::Retained, 2);
    drop(app);
    append("third");
    let reopened = run.start(&clock);
    assert_eq!(
        wait(&reopened, Prices::Retained, 3)
            .known_cost_usd
            .as_deref(),
        Some("0.008")
    );
    fs::remove_file(file).unwrap();
    wait(&reopened, Prices::Builtin, 3);
    append("fourth");
    assert_eq!(
        wait(&reopened, Prices::Builtin, 4)
            .known_cost_usd
            .as_deref(),
        Some("0.009")
    );
}

#[test]
fn manual_pause_and_sleep_are_independent_and_refresh_cannot_bypass_either() {
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let base = data["epochMs"].as_i64().unwrap();
    let clock = Arc::new(AtomicI64::new(base + 500));
    let tick = Arc::clone(&clock);
    let request = HistoryRequest {
        scope: Scope {
            range: Range::Today,
            zone: "UTC".into(),
            source: None,
            model: None,
        },
        page: 1,
        tab: Tab::Usage,
        snapshot: None,
    };
    fs::File::create(
        run.0
            .join("kimi/sessions/wm_x/session_y/agents/a/wire.jsonl"),
    )
    .unwrap();
    // No timer can deliver these updates within the six-second test deadline.
    let app = run.start_with(
        move || tick.load(Ordering::Acquire),
        Duration::from_secs(60),
    );
    let synced = |at| {
        let source = &app.collection().unwrap().sources[0];
        source.phase == Phase::Following && source.last_success_ms == Some(base + at)
    };
    let live = || app.live(&request.scope).unwrap();
    let history = || app.history(&request).unwrap().summary.records;
    let cancel = |idx: usize| {
        let mut row = data["first"][idx].clone();
        row["type"] = "alpha.cancel".into();
        run.append(Tool::Kimi, &row);
    };
    until(|| synced(500));
    assert!(!app.collection_paused());
    clock.store(base + 5500, Ordering::Release);
    run.append(Tool::Kimi, &data["first"][0]);
    run.append(Tool::Kimi, &data["first"][1]);
    run.append(Tool::Kimi, &data["speed"][0]);
    app.refresh_collection();
    until(|| synced(5500));
    assert_eq!(live().active.len(), 2);
    assert_eq!(live().recent.unwrap().samples, 1);
    cancel(0);
    clock.store(base + 5600, Ordering::Release);
    app.refresh_collection();
    until(|| synced(5600));
    assert_eq!(live().active.len(), 1);
    app.pause_collection();
    app.pause_collection();
    assert!(app.collection_paused() && app.collection().unwrap().paused);
    assert!(live().active.is_empty() && live().recent.is_none());
    cancel(1);
    run.append(Tool::Kimi, &data["speed"][1]);
    clock.store(base + 6500, Ordering::Release);
    app.set_sleeping(true);
    app.set_sleeping(false);
    app.refresh_collection();
    thread::sleep(Duration::from_millis(100));
    assert!(app.collection_paused() && synced(5600));
    assert_eq!(history(), 1);
    app.set_sleeping(true);
    app.resume_collection();
    app.refresh_collection();
    thread::sleep(Duration::from_millis(100));
    assert!(!app.collection_paused() && !app.collection().unwrap().paused);
    assert!(synced(5600));
    assert_eq!(history(), 1);
    app.set_sleeping(false);
    until(|| synced(6500));
    assert_eq!(history(), 2);
    assert!(live().active.is_empty() && live().recent.is_none());
    // Previously cancelled and catch-up cancelled keys are both suppressed.
    for idx in 0..2 {
        run.append(Tool::Kimi, &data["second"][idx]);
    }
    let mut fresh = data["second"][0].clone();
    fresh["alpha"]["response"] = "new".into();
    fresh["model"] = "new-model".into();
    run.append(Tool::Kimi, &fresh);
    run.append(Tool::Kimi, &data["speed"][2]);
    clock.store(base + 8500, Ordering::Release);
    app.resume_collection();
    app.refresh_collection();
    until(|| synced(8500));
    let now = live();
    assert_eq!(now.active.len(), 1);
    assert_eq!(now.active[0].raw_model.as_deref(), Some("new-model"));
    assert_eq!(now.recent.unwrap().samples, 1);
    app.pause_collection();
    run.append(Tool::Kimi, &data["end"][0]);
    app.request_stop();
    app.resume_collection();
    app.refresh_collection();
    app.stop();
    assert_eq!(history(), 3);
}

#[test]
fn pause_during_discovery_commits_the_frozen_round_without_online_evidence() {
    use std::sync::{Mutex, mpsc};
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let base = data["epochMs"].as_i64().unwrap();
    let clock = Arc::new(AtomicI64::new(base + 500));
    let tick = Arc::clone(&clock);
    let (arrive, frozen) = mpsc::channel();
    let (release, go) = mpsc::channel();
    let gate = Mutex::new(go);
    let ticks = AtomicI64::new(0);
    fs::File::create(
        run.0
            .join("kimi/sessions/wm_x/session_y/agents/a/wire.jsonl"),
    )
    .unwrap();
    let app = run.start_with(
        move || {
            let now = tick.load(Ordering::Acquire);
            if now == base + 5500 && ticks.fetch_add(1, Ordering::AcqRel) == 1 {
                arrive.send(()).unwrap();
                gate.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(6))
                    .unwrap();
            }
            now
        },
        Duration::from_secs(60),
    );
    until(|| app.collection().unwrap().sources[0].phase == Phase::Following);
    run.append(Tool::Kimi, &data["first"][0]);
    run.append(Tool::Kimi, &data["speed"][0]);
    clock.store(base + 5500, Ordering::Release);
    app.refresh_collection();
    frozen.recv_timeout(Duration::from_secs(6)).unwrap();
    app.pause_collection();
    run.append(Tool::Kimi, &data["speed"][1]);
    release.send(()).unwrap();
    until(|| app.collection().unwrap().version != "0");
    let request = HistoryRequest {
        scope: Scope {
            range: Range::Today,
            zone: "UTC".into(),
            source: None,
            model: None,
        },
        page: 1,
        tab: Tab::Usage,
        snapshot: None,
    };
    assert!(app.collection().unwrap().paused);
    assert_eq!(app.history(&request).unwrap().summary.records, 1);
    let view = app.live(&request.scope).unwrap();
    assert!(view.active.is_empty() && view.recent.is_none());
    clock.store(base + 6500, Ordering::Release);
    app.resume_collection();
    until(|| app.collection().unwrap().sources[0].last_success_ms == Some(base + 6500));
    assert_eq!(app.history(&request).unwrap().summary.records, 2);
    let view = app.live(&request.scope).unwrap();
    assert!(view.active.is_empty() && view.recent.is_none());
}

#[test]
fn brief_sleep_discards_live_and_recent_then_catches_up_history_only() {
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let base = data["epochMs"].as_i64().unwrap();
    let clock = Arc::new(AtomicI64::new(base + 500));
    fs::File::create(
        run.0
            .join("kimi/sessions/wm_x/session_y/agents/a/wire.jsonl"),
    )
    .unwrap();
    let scope = Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: Some(Tool::Kimi),
        model: None,
    };
    let app = run.start(&clock);
    until(|| app.collection().unwrap().sources[0].phase == Phase::Following);
    clock.store(base + 5500, Ordering::Release);
    run.append(Tool::Kimi, &data["first"][0]);
    run.append(Tool::Kimi, &data["speed"][0]);
    until(|| {
        let live = app.live(&scope).unwrap();
        live.active.len() == 1 && live.recent.is_some()
    });
    app.set_sleeping(true);
    let live = app.live(&scope).unwrap();
    assert!(live.active.is_empty() && live.recent.is_none());
    clock.store(base + 6500, Ordering::Release);
    run.append(Tool::Kimi, &data["second"][1]);
    run.append(Tool::Kimi, &data["speed"][1]);
    app.set_sleeping(false);
    let request = HistoryRequest {
        scope: scope.clone(),
        tab: Tab::Usage,
        page: 1,
        snapshot: None,
    };
    until(|| {
        app.history(&request).unwrap().summary.records == 2
            && app.collection().unwrap().sources[0].last_success_ms == Some(base + 6500)
    });
    assert_eq!(
        app.history(&request).unwrap().summary.average_tok_s,
        Some(25.)
    );
    let live = app.live(&scope).unwrap();
    assert!(live.active.is_empty() && live.recent.is_none());
    clock.store(base + 8500, Ordering::Release);
    run.append(Tool::Kimi, &data["speed"][2]);
    until(|| {
        app.live(&scope)
            .unwrap()
            .recent
            .is_some_and(|r| r.samples == 1 && r.median_tok_s == 60.)
    });
    app.set_sleeping(true);
    app.stop();
}

#[test]
fn cancelling_before_sleep_and_during_wake_catch_up_cannot_revive_either_key() {
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let base = data["epochMs"].as_i64().unwrap();
    let clock = Arc::new(AtomicI64::new(base + 500));
    let scope = Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    };
    fs::File::create(
        run.0
            .join("kimi/sessions/wm_x/session_y/agents/a/wire.jsonl"),
    )
    .unwrap();
    let app = run.start(&clock);
    let synced = |at| {
        let source = &app.collection().unwrap().sources[0];
        source.phase == Phase::Following && source.last_success_ms == Some(base + at)
    };
    until(|| synced(500));
    clock.store(base + 1500, Ordering::Release);
    for idx in 0..2 {
        run.append(Tool::Kimi, &data["first"][idx]);
    }
    until(|| app.live(&scope).unwrap().active.len() == 2);
    let cancel = |idx: usize| {
        let mut row = data["first"][idx].clone();
        row["type"] = "alpha.cancel".into();
        run.append(Tool::Kimi, &row);
    };
    cancel(0);
    until(|| app.live(&scope).unwrap().active.len() == 1);
    app.set_sleeping(true);
    cancel(1);
    clock.store(base + 3500, Ordering::Release);
    app.set_sleeping(false);
    until(|| synced(3500));
    // An interrupted in-flight poll may have recorded the first success.
    clock.store(base + 3600, Ordering::Release);
    until(|| synced(3600));
    assert!(app.live(&scope).unwrap().active.is_empty());
    clock.store(base + 5500, Ordering::Release);
    for idx in 0..2 {
        run.append(Tool::Kimi, &data["second"][idx]);
    }
    let mut new_key = data["second"][0].clone();
    new_key["alpha"]["response"] = "fresh".into();
    new_key["model"] = "fresh-model".into();
    run.append(Tool::Kimi, &new_key);
    run.append(Tool::Kimi, &data["speed"][0]);
    until(|| app.collection().unwrap().version != "0");
    let live = app.live(&scope).unwrap();
    assert_eq!(live.active.len(), 1);
    assert_eq!(live.active[0].raw_model.as_deref(), Some("fresh-model"));
    assert_eq!(live.active[0].tok_s, None);
    assert_eq!(live.recent.unwrap().samples, 1);
}

#[test]
fn a_clock_jump_during_discovery_rebaselines_the_same_poll_and_not_the_next_one() {
    let run = Run::new();
    let data: Value = serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    let base = data["epochMs"].as_i64().unwrap();
    let mut first = data["first"][0].clone();
    first["timestamp"] = "2025-01-01T00:00:15Z".into();
    let mut terminal = data["speed"][0].clone();
    terminal["timestamp"] = "2025-01-01T00:00:15Z".into();
    let path = run
        .0
        .join("kimi/sessions/wm_x/session_y/agents/a/wire.jsonl");
    fs::File::create(&path).unwrap();
    let home = run.0.join("home");
    let isolated = AlphaHome::claim(&run.0, &home, &home, &run.0.join("tmp")).unwrap();
    let clock = Arc::new(AtomicI64::new(base + 500));
    let tick = clock.clone();
    let app = Runtime::start(
        isolated,
        move || {
            let time = tick.load(Ordering::Acquire);
            if time == base + 900
                && tick
                    .compare_exchange(time, base + 15_500, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                // Tick returns +900ms. Discovery freezes both additions at +15.5s.
                let mut file = OpenOptions::new().append(true).open(&path).unwrap();
                writeln!(file, "{first}\n{terminal}").unwrap();
            }
            time
        },
        Duration::from_millis(100),
    )
    .unwrap();
    let scope = Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    };
    until(|| app.collection().unwrap().sources[0].phase == Phase::Following);
    clock.store(base + 900, Ordering::Release);
    until(|| app.collection().unwrap().version != "0");
    let recovered = app.live(&scope).unwrap();
    assert!(recovered.active.is_empty() && recovered.recent.is_none());
    let request = HistoryRequest {
        scope: scope.clone(),
        tab: Tab::Usage,
        page: 1,
        snapshot: None,
    };
    assert_eq!(
        app.history(&request).unwrap().summary.output.as_deref(),
        Some("10")
    );

    clock.store(base + 16_500, Ordering::Release);
    let mut next = data["second"][0].clone();
    next["timestamp"] = "2025-01-01T00:00:16Z".into();
    run.append(Tool::Kimi, &next);
    until(|| app.live(&scope).unwrap().active.len() == 1);
    let first_fresh = app.live(&scope).unwrap();
    assert_eq!(first_fresh.active[0].tok_s, None);
    assert!(first_fresh.recent.is_none());
}
