#![cfg(unix)]
use agent_usage_monitor::{
    monitor::Tool,
    observation::{Error, Follow, inspect},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

struct Sample(PathBuf);
impl Sample {
    fn new(name: &str, bytes: &[u8]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "observation-failures-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let sample = Self(dir.join(name));
        fs::write(&sample.0, bytes).unwrap();
        sample
    }

    fn append(&self, bytes: &[u8]) {
        fs::OpenOptions::new()
            .append(true)
            .open(&self.0)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    fn inspect(&self, tool: Tool) -> Value {
        serde_json::to_value(inspect(tool, &self.0, "test").unwrap()).unwrap()
    }
}
impl Drop for Sample {
    fn drop(&mut self) {
        fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
    }
}

fn follow_and_compare(tool: Tool, name: &str, chunks: &[&[u8]]) -> Value {
    let file = Sample::new(name, b"");
    let mut follow = Follow::start(tool, &file.0, "test").unwrap();
    for chunk in chunks {
        file.append(chunk);
        follow.poll().unwrap();
    }
    let report = serde_json::to_value(follow.finish().unwrap()).unwrap();
    assert_eq!(report["meters"], file.inspect(tool));
    report
}

#[test]
fn mixed_failures_publish_only_counts_and_never_salvage_usage() {
    let wrong_type = br#"{"type":"response_item","payload":{"model":"hidden-model","response_id":"hidden-key","usage":{"output_tokens":91},"duration_ms":"hidden-body"}}
"#;
    let duplicate =
        br#"{"type":"response_item","payload":{"usage":{},"usage":{"output_tokens":92}}}
"#;
    let report = follow_and_compare(
        Tool::Codex,
        "rollout-hidden-file.jsonl",
        &[wrong_type, b"\xff\n{!}\n", duplicate, b"{\n"],
    );
    let meters = &report["meters"];
    assert_eq!(meters["invalid"], 5);
    assert_eq!(meters["usageRecords"], 0);
    assert_eq!(meters["distinctResponseIds"], 0);
    assert_eq!(meters["withModel"], 0);
    assert_eq!(
        meters["failures"],
        json!({
            "oversized": 0, "utf8": 1, "syntax": 1, "incomplete": 1, "shape": 2, "io": 0
        })
    );
    let points = report["timeline"].as_array().unwrap();
    assert_eq!(points.len(), 5);
    assert!(points.iter().all(|point| point["kind"] == "gap"));
    let output = report.to_string();
    for secret in [
        "hidden-",
        "observation-failures-",
        "invalid type",
        "duplicate field",
        "at line",
        "output_tokens",
        "duration_ms",
        "{!}",
    ] {
        assert!(!output.contains(secret));
    }
}

#[test]
fn rejected_kimi_shapes_use_only_fixed_buckets_and_never_infer_a_meter() {
    let rows = br#"["secret-array"]
{"type":"usage.record","usage":{"output":"secret-number"}}
{"type":"usage.record","usage":{},"usage":{"output":4}}
{"type":"context.append_loop_event","event":{"type":"step.end","usage":{"inputOther":-1}}}
{"type":"context.append_loop_event","event":"secret-event"}
{"type":"context.append_loop_event","time":"secret-time","event":{"type":"step.end","usage":{"output":33}}}
{"type":"secret-other","model":3,"body":"secret-body"}
{"type":"secret-first","type":"secret-second"}
"#;
    let result = follow_and_compare(Tool::Kimi, "wire.jsonl", &[rows]);
    let m = &result["meters"];
    assert_eq!(m["failures"]["shape"], 8);
    assert_eq!(
        m["kimiShape"],
        json!({
            "envelope": 2, "otherType": 1, "event": 1, "stepUsage": 1,
            "hintUsage": 2, "otherFields": 1
        })
    );
    assert_eq!(m["terminals"], 0);
    assert!(m.get("kimi").is_none());
    assert!(
        result["timeline"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["kind"] == "gap")
    );
    let report = result.to_string();
    for forbidden in ["secret-", "step.end", "invalid type", "duplicate field"] {
        assert!(!report.contains(forbidden));
    }
}

#[test]
fn syntax_gap_breaks_codex_context_and_response_aliases() {
    let header = r#"{"type":"session_meta","payload":{"id":"thread-demo"}}"#;
    let receipt = r#"{"type":"response_item","payload":{"thread_id":"thread-demo","session_id":"thread-demo","response_id":"response-demo","usage":{"output_tokens":2}}}"#;
    let before = format!("{header}\n{receipt}\n");
    let after = format!("{receipt}\n");
    let report = follow_and_compare(
        Tool::Codex,
        "rollout-gap.jsonl",
        &[before.as_bytes(), b"{!}\n", after.as_bytes()],
    );
    let meters = &report["meters"];
    assert_eq!(meters["invalid"], 1);
    assert_eq!(meters["usageRecords"], 2);
    assert_eq!(meters["codex"]["usage"]["matchingContext"], 1);
    let points = &report["timeline"];
    assert_eq!(points[2]["kind"], "gap");
    assert_ne!(points[1]["segment"], points[3]["segment"]);
    assert_ne!(points[1]["responseAlias"], points[3]["responseAlias"]);
    assert_eq!(meters["failures"]["syntax"], 1);
}

#[test]
fn invalid_utf8_in_ignored_text_rejects_the_entire_record() {
    let file = Sample::new(
        "wire.jsonl",
        b"{\"type\":\"usage.record\",\"body\":\"\xff\"}\n",
    );
    let report = file.inspect(Tool::Kimi);
    assert_eq!(report["invalid"], 1);
    assert_eq!(report["failures"]["utf8"], 1);
    assert_eq!(report["failures"]["syntax"], 0);
    assert!(report.get("kimi").is_none());
}

#[test]
fn oversized_precedes_utf8_in_inspection_and_still_aborts_follow() {
    let file = Sample::new("wire.jsonl", b"");
    let mut follow = Follow::start(Tool::Kimi, &file.0, "test").unwrap();
    let mut bytes = vec![0xff; 256 * 1024 + 1];
    bytes.push(b'\n');
    file.append(&bytes);
    assert_eq!(follow.poll(), Err(Error::TooLarge));
    assert!(matches!(follow.finish(), Err(Error::TooLarge)));
    let report = file.inspect(Tool::Kimi);
    assert_eq!(report["invalid"], 1);
    assert_eq!(report["failures"]["oversized"], 1);
    assert_eq!(report["failures"]["utf8"], 0);
}

#[test]
fn only_delimited_truncated_json_is_incomplete() {
    let report = follow_and_compare(Tool::Kimi, "wire.jsonl", &[b"{", b"\r", b"\n{"]);
    let meters = &report["meters"];
    assert_eq!(meters["lines"], 1);
    assert_eq!(meters["partialTail"], true);
    assert_eq!(meters["invalid"], 1);
    assert_eq!(meters["failures"]["incomplete"], 1);
    assert_eq!(meters["failures"]["syntax"], 0);
}

#[test]
fn valid_record_and_unterminated_tail_publish_numeric_zeros() {
    let file = Sample::new("wire.jsonl", b"{\"type\":\"usage.record\"}\n{");
    let report = file.inspect(Tool::Kimi);
    assert_eq!(report["lines"], 1);
    assert_eq!(report["partialTail"], true);
    assert_eq!(report["invalid"], 0);
    assert_eq!(
        report["failures"],
        json!({
            "oversized": 0, "utf8": 0, "syntax": 0, "incomplete": 0, "shape": 0, "io": 0
        })
    );
}
