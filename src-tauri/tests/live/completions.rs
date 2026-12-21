use super::*;
use agent_usage_monitor::{
    kimi,
    ledger::Ledger,
    recent::{Pass, Recent, RecentSamples},
    sync::SelectedFile,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, UNIX_EPOCH},
};

const FILE: &str = "demo/wire.jsonl";
struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "live-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        fs::create_dir(dir.join("demo")).unwrap();
        fs::write(dir.join(FILE), "").unwrap();
        Self(dir)
    }

    fn follow(&self, recent: &mut Recent<'_>, ms: i64, records: &[Value]) -> u128 {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(self.0.join(FILE))
            .unwrap();
        let mut keys = BTreeMap::new();
        for record in records {
            keys.insert(
                file.metadata().unwrap().len(),
                record["alpha"]["response"].as_str().unwrap(),
            );
            writeln!(file, "{record}").unwrap();
        }
        let selection = SelectedFile::kimi(
            kimi::WireInput {
                sessions_root: &self.0,
                relative_wire: Path::new(FILE),
                stream: "live",
            },
            |offset, _| {
                Some(kimi::Binding::Independent(kimi::Identity {
                    key: keys[&offset].into(),
                    session: "A".into(),
                    agent: None,
                    parent_agent: None,
                }))
            },
        );
        recent
            .sync_once(&mut [selection], Pass::Follow, || {
                UNIX_EPOCH + Duration::from_millis((EPOCH + ms) as u64)
            })
            .kimi
            .effects()
            .inserted
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn terminal(
    key: &str,
    second: u8,
    model: Option<&str>,
    output: u64,
    duration: Option<u64>,
) -> Value {
    json!({"type":"step.end","alpha":{"response":key},"timestamp":format!("2025-01-01T00:00:{second:02}Z"),"payload":{"usage":{"output_tokens":output},"model":model,"llmStreamDurationMs":duration,"totalDurationMs":8000,"timeToFirstTokenMs":300}})
}

#[test]
fn ac2_02_detached_snapshot_keeps_only_online_generation_and_expires_by_source_time() {
    let snapshot: RecentSamples = {
        let run = Run::new();
        let db = Ledger::open(run.0.join("usage.sqlite3")).unwrap();
        let mut recent = Recent::new(&db);
        assert_eq!(
            run.follow(
                &mut recent,
                3_000,
                &[terminal("old", 2, Some("alpha"), 100, Some(500))]
            ),
            1
        );
        let fixture: Value =
            serde_json::from_str(include_str!("../fixtures/alpha/signals.json")).unwrap();
        let mut records = fixture["speed"].as_array().unwrap().clone();
        records.extend([
            terminal("short", 8, Some("bad"), 50, Some(99)),
            terminal("zero", 8, Some("bad"), 0, Some(100)),
            terminal("total", 8, Some("bad"), 50, None),
        ]);
        assert_eq!(run.follow(&mut recent, 9_000, &records), 6);
        recent.snapshot()
    };
    std::thread::spawn(move || {
        let live = Live::default();
        let read =
            |scope: &Scope, start, now| live.read(scope, EPOCH + start, EPOCH + now, &snapshot);
        let view = read(&all(), 0, 10_000);
        assert!(view.active.is_empty());
        assert_eq!(
            view.recent,
            Some(agent_usage_monitor::monitor::Completion {
                samples: 3,
                median_tok_s: 30.0,
                completed_ms: EPOCH + 8_000,
                observed_ms: EPOCH + 9_000,
                estimated: false
            })
        );
        assert_eq!(
            read(&all(), 6_000, 10_000).recent.unwrap().median_tok_s,
            45.0
        );
        assert_eq!(read(&all(), 0, 305_000).recent.unwrap().samples, 2);
        assert_eq!(read(&all(), 0, 308_000).recent, None);
        assert_eq!(read(&all(), 0, 8_999).recent, None);
        assert_eq!(read(&fixed(), 0, 10_000).recent, None);
        assert_eq!(
            read(&by_model(Tool::Kimi, Some("bad")), 0, 10_000).recent,
            None
        );
        assert_eq!(
            read(&by_model(Tool::Codex, Some("alpha")), 0, 10_000).recent,
            None
        );
    })
    .join()
    .unwrap();
}

#[test]
fn five_newer_steps_of_another_model_cannot_evict_matches_in_the_file_or_snapshot() {
    let run = Run::new();
    let db = Ledger::open(run.0.join("usage.sqlite3")).unwrap();
    let mut recent = Recent::new(&db);
    assert_eq!(run.follow(&mut recent, 1_000, &[]), 0);
    let mut batch = vec![
        terminal("one", 2, Some("rare"), 42, Some(1000)),
        terminal("two", 3, None, 7, Some(100)),
    ];
    for i in 1..=6 {
        batch.push(terminal(
            &format!("other-{i}"),
            3 + i,
            Some("busy"),
            u64::from(i),
            Some(1000),
        ));
    }
    assert_eq!(run.follow(&mut recent, 10_000, &batch), 8);
    let snapshot = recent.snapshot();
    let read = |scope: &Scope| {
        Live::default()
            .read(scope, EPOCH, EPOCH + 11_000, &snapshot)
            .recent
            .unwrap()
    };
    let rare = read(&by_model(Tool::Kimi, Some("rare")));
    assert_eq!((rare.samples, rare.median_tok_s), (1, 42.0));
    assert_eq!(read(&by_model(Tool::Kimi, None)).median_tok_s, 70.0);
    let global = read(&all());
    assert_eq!((global.samples, global.median_tok_s), (5, 4.0));
    assert_eq!(read(&by_model(Tool::Kimi, Some("busy"))), global);
    let alias =
        json!({"alpha":{"response":"two"}, "type":"usage.record","payload":{"model":"late"}});
    assert_eq!(run.follow(&mut recent, 11_000, &[alias]), 0);
    let after = recent.snapshot();
    let view = Live::default().read(
        &by_model(Tool::Kimi, Some("late")),
        EPOCH,
        EPOCH + 11_000,
        &after,
    );
    assert_eq!(view.recent, None);
    assert_eq!(
        Live::default()
            .read(&all(), EPOCH, EPOCH + 11_000, &after)
            .recent,
        Some(global)
    );
}

#[test]
fn undisplayable_labels_match_the_unknown_model_bucket_in_both_panels() {
    let run = Run::new();
    let db = Ledger::open(run.0.join("usage.sqlite3")).unwrap();
    let mut recent = Recent::new(&db);
    assert_eq!(run.follow(&mut recent, 1_000, &[]), 0);
    let label = "private:identifier";
    let step = terminal("unknown", 2, Some(label), 10, Some(1000));
    assert_eq!(run.follow(&mut recent, 3_000, &[step]), 1);
    let mut live = Live::default();
    live.observe(Signal {
        model: Some(label.into()),
        ..count(2_500, 10)
    });
    let view = live.read(
        &by_model(Tool::Kimi, None),
        EPOCH,
        EPOCH + 3_000,
        &recent.snapshot(),
    );
    assert_eq!(view.active.len(), 1);
    assert_eq!(view.active[0].raw_model, None);
    assert_eq!(view.recent.unwrap().samples, 1);
}
