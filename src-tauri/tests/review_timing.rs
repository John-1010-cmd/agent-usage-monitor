#![cfg(unix)]

use agent_usage_monitor::{
    codex::{Binding, Input, PayloadEvidence, PayloadField},
    kimi::{
        WireInput,
        nested::{Evidence, Profile, Step, TimeUnit},
    },
    ledger::Ledger,
    monitor::{History, HistoryRequest, Range, Scope, Tab},
    recent::{Pass, Recent},
    sync::{Outcome, SelectedFile},
};
use std::{
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const EPOCH: i64 = 1_735_689_600_000;
const WIRE: &str = include_str!("fixtures/b2/wire.jsonl");
const FILE: &str = "session/wire.jsonl";

fn time(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(EPOCH as u64 + ms)
}

struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "review-timing-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    fn ledger(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }

    fn append(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    fn kimi<'a>(&'a self, stream_is_generation: bool, uuid: &'a str) -> SelectedFile<'a> {
        SelectedFile::kimi_nested(
            WireInput {
                sessions_root: &self.0,
                relative_wire: Path::new(FILE),
                stream: "wire",
            },
            Profile {
                session: "session",
                time: TimeUnit::UnixMilliseconds,
                input_other_is_new: true,
                stream_is_generation,
            },
            move |_| {
                Some(Evidence::IndependentWithModel(Step {
                    agent: "worker".into(),
                    turn_id: "turn".into(),
                    message_id: "msg".into(),
                    uuid: uuid.into(),
                }))
            },
        )
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn history(db: &Ledger) -> History {
    let request = HistoryRequest {
        scope: Scope {
            range: Range::Today,
            zone: "UTC".into(),
            source: None,
            model: None,
        },
        tab: Tab::Usage,
        page: 1,
        snapshot: None,
    };
    db.history(&request, EPOCH + 10_000, "b2").unwrap()
}

#[test]
fn kimi_stream_needs_attestation_for_history_and_recent_and_replay_adds_neither() {
    // The hint has no proven target. Keep the begin and both copies of the terminal.
    let lines: Vec<_> = WIRE.split_inclusive('\n').collect();
    for trusted in [false, true] {
        let run = Run::new();
        let db = run.ledger();
        let mut recent = Recent::new(&db);
        let mut files = [run.kimi(trusted, "step-a")];
        run.append(FILE, lines[0]);
        let start = recent.sync_once(&mut files, Pass::CatchUp, || time(100));
        assert_eq!(start.kimi.files[0].outcome, Outcome::ReadThrough);
        run.append(FILE, lines[2]);
        let follow = recent.sync_once(&mut files, Pass::Follow, || time(2100));
        assert_eq!(follow.kimi.effects().inserted, 1);
        let completion = recent.summary(time(2100), None);
        assert_eq!(
            completion.map(|s| (s.samples, s.median_tok_s)),
            trusted.then_some((1, 30.0))
        );

        run.append(FILE, lines[3]);
        let replay = recent.sync_once(&mut files, Pass::Follow, || time(3000));
        assert_eq!(replay.kimi.confirmed_lines(), 1);
        assert_eq!(recent.summary(time(3000), None), completion);
        let view = history(&db);
        assert_eq!(view.summary.records, 1);
        assert_eq!(view.summary.output.as_deref(), Some("60"));
        assert_eq!(
            view.rows[0].generation_ms.as_deref(),
            trusted.then_some("2000")
        );
        assert_eq!(view.summary.speed_samples, u32::from(trusted));
        assert_eq!(view.summary.average_tok_s, trusted.then_some(30.0));
    }
}

#[test]
fn eligible_kimi_steps_feed_weighted_history_and_a_separate_recent_median() {
    let run = Run::new();
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    run.append(FILE, "");
    let start = recent.sync_once(&mut [run.kimi(true, "step-a")], Pass::CatchUp, || time(0));
    assert_eq!(start.kimi.files[0].outcome, Outcome::ReadThrough);
    let mut step: serde_json::Value = serde_json::from_str(WIRE.lines().nth(2).unwrap()).unwrap();
    for (at, id, output, ms) in [
        (2000, "step-a", Some(60), Some(2000)),
        (2200, "threshold", Some(24), Some(100)),
        (2400, "short", Some(60), Some(99)),
        (3600, "zero", Some(0), Some(1000)),
        (4800, "missing-output", None, Some(1000)),
        (6000, "missing-time", Some(60), None),
    ] {
        step["time"] = (EPOCH + at).into();
        step["event"]["uuid"] = id.into();
        step["event"]["usage"]["output"] = output.into();
        step["event"]["llmStreamDurationMs"] = ms.into();
        run.append(FILE, &format!("{step}\n"));
        let report = recent.sync_once(&mut [run.kimi(true, id)], Pass::Follow, || time(at as u64));
        assert_eq!(report.kimi.effects().inserted, 1, "{id}");
    }
    let view = history(&db);
    assert_eq!(view.summary.records, 6);
    assert_eq!(view.summary.output.as_deref(), Some("204"));
    // 84 tokens in 2.1 s; the two individual rates are 30 and 240 tok/s.
    assert_eq!(view.summary.speed_samples, 2);
    assert_eq!(view.summary.average_tok_s, Some(40.0));
    let completion = recent.summary(time(6000), None).unwrap();
    assert_eq!(completion.samples, 2);
    assert_eq!(completion.median_tok_s, 135.0);
    assert_eq!(completion.last_completed_ms, EPOCH + 2200);
}

#[test]
fn kimi_catchup_and_unread_steps_at_restart_only_contribute_to_history() {
    let run = Run::new();
    let terminal = WIRE.split_inclusive('\n').nth(2).unwrap();
    run.append(FILE, terminal);
    {
        let db = run.ledger();
        let mut recent = Recent::new(&db);
        let report = recent.sync_once(&mut [run.kimi(true, "step-a")], Pass::CatchUp, || {
            time(2100)
        });
        assert_eq!(report.kimi.effects().inserted, 1);
        assert_eq!(recent.summary(time(2100), None), None);
    }

    let unread = terminal
        .replace("step-a", "step-b")
        .replace("1735689602000", "1735689605000");
    run.append(FILE, &unread);
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    let report = recent.sync_once(&mut [run.kimi(true, "step-b")], Pass::Follow, || time(5100));
    assert_eq!(report.kimi.effects().inserted, 1);
    assert_eq!(recent.summary(time(5100), None), None);
    let view = history(&db);
    assert_eq!(view.summary.output.as_deref(), Some("120"));
    assert_eq!(view.summary.speed_samples, 2);
    assert_eq!(view.summary.average_tok_s, Some(30.0));
}

#[test]
fn codex_task_duration_and_first_token_wait_never_time_the_response() {
    const ROLLOUT: &str = include_str!("fixtures/b2/rollout-synthetic.jsonl");
    const PATH: &str = "rollout-synthetic.jsonl";
    let lines: Vec<_> = ROLLOUT.split_inclusive('\n').collect();
    let run = Run::new();
    let db = run.ledger();
    let mut recent = Recent::new(&db);
    let prefix = [lines[0], lines[1]].concat();
    run.append(PATH, &prefix);
    let response_at = prefix.len() as u64;
    let mut files = [SelectedFile::codex(
        Input {
            root: &run.0,
            relative_jsonl: Path::new(PATH),
            stream: "rollout",
        },
        |offset| {
            (offset == response_at).then(|| {
                Binding::Payload(PayloadEvidence {
                    field: PayloadField::Usage,
                    thread: "thread-b2".into(),
                    response: "response-a".into(),
                    turn: Some("turn".into()),
                    input_is_total: true,
                    timestamp_is_completion: true,
                })
            })
        },
    )];
    let start = recent.sync_once(&mut files, Pass::CatchUp, || time(100));
    assert_eq!(start.codex.files[0].outcome, Outcome::ReadThrough);
    // Keep task_complete alongside the response; omit the unpaired count and duplicate.
    run.append(PATH, lines[2]);
    run.append(PATH, lines[4]);
    let report = recent.sync_once(&mut files, Pass::Follow, || time(3100));
    assert_eq!(report.codex.confirmed_lines(), 2);
    assert_eq!(recent.summary(time(3100), None), None);
    let view = history(&db);
    assert_eq!(view.summary.records, 1);
    assert_eq!(view.summary.output.as_deref(), Some("90"));
    assert_eq!(view.rows[0].occurred_at_ms, EPOCH + 3000);
    assert_eq!(view.rows[0].generation_ms, None);
    assert_eq!(view.rows[0].ttft_ms, None);
    assert_eq!(view.summary.speed_samples, 0);
    assert_eq!(view.summary.average_tok_s, None);
    assert!(!view.summary.estimated);
}
