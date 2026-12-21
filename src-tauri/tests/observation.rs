#![cfg(unix)]
use agent_usage_monitor::{
    monitor::Tool,
    observation::{Error, Follow, inspect},
};
use std::{
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "observation-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str, data: &str) -> PathBuf {
        let file = self.0.join(name);
        fs::write(&file, data).unwrap();
        file
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn follow_appends(tool: Tool, name: &str, chunks: &[&str]) -> serde_json::Value {
    let run = Run::new();
    let path = run.file(name, "");
    let mut follow = Follow::start(tool, &path, "test").unwrap();
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    for chunk in chunks {
        file.write_all(chunk.as_bytes()).unwrap();
        follow.poll().unwrap();
    }
    let report = serde_json::to_value(follow.finish().unwrap()).unwrap();
    let inspected = inspect(tool, &path, "test").unwrap();
    assert_eq!(report["meters"], serde_json::to_value(inspected).unwrap());
    report
}

#[test]
fn appended_meters_match_inspection_across_split_lines_gaps_and_partial_tails() {
    for (tool, name, sample, lines) in [
        (
            Tool::Kimi,
            "wire.jsonl",
            include_str!("fixtures/kimi-nested/wire.jsonl"),
            4,
        ),
        (
            Tool::Codex,
            "rollout-test.jsonl",
            include_str!("fixtures/codex-meters/rollout.jsonl"),
            6,
        ),
    ] {
        let (first, rest) = sample.split_once('\n').unwrap();
        let report = follow_appends(tool, name, &[first, "\r", "\n", rest, "bad\r\n{"]);
        assert_eq!(report["meters"]["lines"], lines);
        assert_eq!(report["meters"]["invalid"], 1);
        assert_eq!(report["meters"]["partialTail"], true);
    }
}

fn timeline_fields(report: &serde_json::Value) -> Vec<serde_json::Value> {
    report["timeline"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| {
            serde_json::json!([
                point["kind"],
                point.get("responseAlias").unwrap(),
                point["hasOutput"]
            ])
        })
        .collect()
}

#[test]
fn kimi_timeline_uses_only_the_four_explicit_fields_and_keeps_loop_usage_nonterminal() {
    let input = concat!(
        include_str!("fixtures/kimi-nested/wire.jsonl"),
        r#"{"type":"context.append_loop_event","agentId":"demo-worker","event":{"type":"progress","turnId":"turn-demo","messageId":"message-demo","uuid":"end-demo","usage":{"output":0}}}
{"type":"usage.record","agentId":"demo-worker","turnId":"turn-demo","messageId":"message-demo","uuid":"end-demo"}
{"type":"context.append_loop_event","agentId":"other-agent","event":{"type":"step.begin","turnId":"turn-demo","messageId":"message-demo","uuid":"end-demo"}}
{"type":"context.append_loop_event","agentId":"demo-worker","uuid":"end-demo","event":{"type":"step.end","turnId":"turn-demo","messageId":"message-demo"}}
{"type":"context.append_loop_event","event":{"type":"progress"}}
[]
"#
    );
    let report = follow_appends(Tool::Kimi, "wire.jsonl", &[input]);
    assert_eq!(
        timeline_fields(&report),
        [
            serde_json::json!(["stepBegin", null, false]),
            serde_json::json!(["stepEnd", "r1", true]),
            serde_json::json!(["usageRecord", null, true]),
            serde_json::json!(["loopUsage", "r1", true]),
            serde_json::json!(["usageRecord", "r1", false]),
            serde_json::json!(["stepBegin", "r2", false]),
            serde_json::json!(["stepEnd", null, false]),
            serde_json::json!(["gap", null, false]),
        ]
    );
    assert_eq!(report["meters"]["terminals"], 2);
    assert_eq!(report["meters"]["output"], 1);
    assert_eq!(report["meters"]["kimi"]["sharedStepKeys"], 0);
    for hidden in ["demo-", "synthetic-loop", "other-agent", "173568960"] {
        assert!(!report.to_string().contains(hidden));
    }
}

#[test]
fn kimi_meter_shape_is_aggregated_without_pairing_by_value_or_revealing_labels() {
    let run = Run::new();
    let input = include_str!("fixtures/kimi-nested/wire.jsonl");
    let path = run.file("wire.jsonl", input);
    let facts = inspect(Tool::Kimi, &path, "0.1-test").unwrap();
    assert_eq!(facts.lines, 3);
    assert_eq!(facts.terminals, 1);
    assert_eq!(facts.with_identity, 1);
    assert_eq!(facts.stream_durations, 1);
    assert_eq!(facts.model_hints, 1);
    assert_eq!(facts.with_model, 0);
    assert!(!facts.verified_version);
    let safe = serde_json::to_string(&facts).unwrap();
    for hidden in [
        "demo-worker",
        "message-demo",
        "synthetic-loop",
        "1735689602123",
        "wire.jsonl",
        "/Users/",
    ] {
        assert!(!safe.contains(hidden));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), input);
    assert_eq!(
        inspect(Tool::Claude, &path, "0.1-test").unwrap_err(),
        Error::Unsupported
    );
}

#[test]
fn codex_timeline_separates_count_totals_and_both_receipts_on_one_line() {
    let input = r#"{"type":"session_meta","payload":{"id":"test-thread"}}
{"type":"turn_context","payload":{"id":"test-turn","model":"test-model"}}
{"type":"event_msg","payload":{"type":"task_started","turn_id":"test-turn"}}
{"type":"event_msg","payload":{"type":"token_count","turn_id":"test-turn","info":{"last_token_usage":{"output_tokens":3}}}}
{"type":"event_msg","timestamp":"2025-01-01T08:00:00+08:00","payload":{"type":"token_count","response_id":"test-r","info":{"total_token_usage":{"output_tokens":0}},"usage":{},"token_usage":{"output_tokens":3}}}
{"type":"event_msg","payload":{"type":"task_complete","id":"test-task","turn_id":"test-turn"}}
{"type":"receipt","payload":{"response_id":"  ","usage":{"output_tokens":3}}}
{"type":"receipt","payload":{"response_id":"test-s","usage":{"output_tokens":3}}}
{"type":"receipt","payload":{"response_id":"test-r","usage":[],"token_usage":{}}}
"#;
    let report = follow_appends(Tool::Codex, "rollout-test.jsonl", &[input]);
    assert_eq!(
        timeline_fields(&report),
        [
            serde_json::json!(["sessionMeta", null, false]),
            serde_json::json!(["taskStarted", null, false]),
            serde_json::json!(["tokenCount", null, false]),
            serde_json::json!(["tokenCount", "r1", true]),
            serde_json::json!(["usage", "r1", false]),
            serde_json::json!(["tokenUsage", "r1", true]),
            serde_json::json!(["taskComplete", null, false]),
            serde_json::json!(["usage", null, true]),
            serde_json::json!(["usage", "r2", true]),
            serde_json::json!(["gap", null, false]),
        ]
    );
    let meters = &report["meters"];
    assert_eq!(meters["countRecords"], 2);
    assert_eq!(meters["codex"]["countIds"], 1);
    assert_eq!(meters["codex"]["tasks"], 1);
    assert_eq!(meters["withIdentity"], 2);
    assert_eq!(meters["sharedResponseIds"], 1);
    assert_eq!(meters["codex"]["usage"]["timed"], 1);
    assert!(!report.to_string().contains("test-"));
}

#[test]
fn codex_keeps_meter_families_separate_and_counts_only_explicit_response_keys() {
    let run = Run::new();
    let data = include_str!("fixtures/codex-meters/rollout.jsonl");
    let path = run.file("rollout-demo.jsonl", data);
    let facts = inspect(Tool::Codex, &path, "1.2.3").unwrap();
    assert_eq!(facts.lines, 5);
    assert_eq!(facts.count_records, 1);
    assert_eq!(facts.usage_records, 2);
    assert_eq!(facts.token_usage_records, 1);
    assert_eq!(facts.distinct_response_ids, 2);
    assert_eq!(facts.shared_response_ids, 1);
    assert_eq!(facts.with_model, 2);
    assert_eq!(facts.consistent_totals, 3);
    assert!(!facts.verified_version);
    assert!(!serde_json::to_string(&facts).unwrap().contains("demo-"));
}

#[test]
fn single_recording_requires_exact_selection_and_refuses_path_aliases() {
    use std::os::unix::fs::symlink;
    let run = Run::new();
    let file = run.file("wire.jsonl", "{}\n");
    assert_eq!(
        inspect(Tool::Codex, &file, "1.0").unwrap_err(),
        Error::InvalidSelection
    );
    for version in ["", "./1.0", "1.2\nextra"] {
        assert_eq!(
            inspect(Tool::Kimi, &file, version).unwrap_err(),
            Error::InvalidSelection
        );
    }
    assert!(inspect(Tool::Kimi, Path::new("wire.jsonl"), "1.0").is_err());
    assert!(inspect(Tool::Kimi, &run.0.join("nested/../wire.jsonl"), "1.0").is_err());
    symlink(&run.0, run.0.join("alias")).unwrap();
    assert!(inspect(Tool::Kimi, &run.0.join("alias/wire.jsonl"), "1.0").is_err());
    symlink(&file, run.0.join("rollout-link.jsonl")).unwrap();
    assert!(inspect(Tool::Codex, &run.0.join("rollout-link.jsonl"), "1.0").is_err());
    fs::hard_link(&file, run.0.join("dup")).unwrap();
    assert!(inspect(Tool::Kimi, &file, "1.0").is_err());
}

#[test]
fn invalid_and_unfinished_records_never_supply_identity_or_meter_evidence() {
    let run = Run::new();
    let data = include_str!("fixtures/kimi-nested/wire.jsonl");
    let path = run.file("wire.jsonl", &format!("bad\r\n[]\n{}", data.trim_end()));
    let facts = inspect(Tool::Kimi, &path, "test").unwrap();
    assert_eq!(
        (
            facts.invalid,
            facts.lines,
            facts.terminals,
            facts.distinct_step_keys,
            facts.model_hints
        ),
        (2, 4, 1, 1, 0)
    );
    assert!(facts.partial_tail);
    fs::write(&path, data.repeat(2)).unwrap();
    let replay = inspect(Tool::Kimi, &path, "test").unwrap();
    assert_eq!(
        (
            replay.terminals,
            replay.with_identity,
            replay.distinct_step_keys
        ),
        (2, 2, 1)
    );
    fs::write(&path, vec![0; 2 * 1024 * 1024 + 1]).unwrap();
    assert_eq!(
        inspect(Tool::Kimi, &path, "test").unwrap_err(),
        Error::TooLarge
    );
}

#[test]
fn kimi_compares_only_explicit_keys_and_distinguishes_the_write_buckets() {
    let run = Run::new();
    let input = concat!(
        include_str!("fixtures/kimi-nested/wire.jsonl"),
        r#"{"type":"usage.record","agentId":"demo-worker","model":"synthetic-secret","time":1735689602123,"turnId":"turn-demo","messageId":"message-demo","uuid":"end-demo","usage":{"inputOther":2,"inputCacheRead":10,"inputCacheCreation":1,"output":6}}"#,
        "\n",
        r#"{"type":"context.append_loop_event","time":1735689602200,"agentId":"second","event":{"type":"step.end","llmStreamDurationMs":25,"usage":{"inputOther":2,"inputCacheRead":10,"inputCacheWrite":0,"output":6}}}"#,
        "\n"
    );
    let report = inspect(Tool::Kimi, &run.file("wire.jsonl", input), "synthetic").unwrap();
    let json = serde_json::to_value(&report).unwrap();
    let k = &json["kimi"];
    assert_eq!(k["starts"], 1);
    assert_eq!(k["terminalTimes"], 2);
    assert_eq!(k["durationFields"], 2);
    assert_eq!(report.stream_durations, 1);
    assert_eq!(k["terminalMeters"]["readAboveOther"], 1);
    assert_eq!(k["terminalMeters"]["writeFields"], 1);
    assert_eq!(k["terminalMeters"]["positiveWrites"], 0);
    assert_eq!(k["hintMeters"]["creationFields"], 1);
    assert_eq!(k["hintMeters"]["positiveCreations"], 1);
    assert_eq!(k["usageRecords"], 2);
    assert_eq!(k["sharedStepKeys"], 1);
    assert!(!json.to_string().contains("synthetic-secret"));
}

#[test]
fn codex_reports_coverage_per_family_and_only_tests_arithmetic_across_intact_counts() {
    let run = Run::new();
    let meter = |total: u32| serde_json::json!({"input_tokens":4*total,"cached_input_tokens":total,"output_tokens":total,"reasoning_output_tokens":total,"total_tokens":5*total});
    let count = |total| serde_json::json!({"type":"event_msg","timestamp":"2025-01-01T00:00:04Z","payload":{"type":"token_count","info":{"last_token_usage":meter(1),"total_token_usage":meter(total)}}});
    let input = format!(
        "{}{}\n{}\nbad\n{}\n{}\n",
        include_str!("fixtures/codex-meters/rollout.jsonl"),
        count(2),
        count(3),
        count(4),
        serde_json::json!({"type":"event_msg","payload":{"type":"task_complete","duration_ms":1000,"time_to_first_token_ms":10}})
    );
    let report = inspect(Tool::Codex, &run.file("rollout-test.jsonl", &input), "test").unwrap();
    let json = serde_json::to_value(&report).unwrap();
    let c = &json["codex"];
    assert_eq!(c["last"]["consistent"], 4);
    assert_eq!(c["total"]["records"], 4);
    assert_eq!(c["total"]["consistent"], 3);
    assert_eq!(c["usage"]["matchingContext"], 2);
    assert_eq!(c["usage"]["timed"], 2);
    assert_eq!(c["tokenUsage"]["modeled"], 0);
    assert_eq!(c["usageIds"], 2);
    assert_eq!(c["tokenUsageIds"], 1);
    assert_eq!(c["countIds"], 0);
    assert_eq!(c["deltaChecks"], 1);
    assert_eq!(c["matchingDeltas"], 1);
    assert_eq!(c["tasksWithTiming"], 1);
    assert_eq!(report.invalid, 1);
    assert!(!json.to_string().contains("demo-"));
}
