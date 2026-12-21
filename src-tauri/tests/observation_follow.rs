#![cfg(unix)]
use agent_usage_monitor::{monitor::Tool, observation::Follow};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

struct Sample(PathBuf);
impl Sample {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "follow-sample-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, []).unwrap();
        Self(path)
    }
    fn append(&self, records: &str) {
        OpenOptions::new()
            .append(true)
            .open(&self.0)
            .unwrap()
            .write_all(records.as_bytes())
            .unwrap();
    }
}
impl Drop for Sample {
    fn drop(&mut self) {
        fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
    }
}

#[test]
fn evidence_is_scoped_to_the_new_complete_lines_of_one_run() {
    let file = Sample::new("wire.jsonl");
    let input = include_str!("fixtures/kimi-nested/wire.jsonl");
    file.append(input);
    let mut follow = Follow::start(Tool::Kimi, &file.0, "0.1-test").unwrap();
    file.append(input);
    follow.poll().unwrap();
    follow.poll().unwrap();
    let report = serde_json::to_value(follow.finish().unwrap()).unwrap();
    assert_eq!(report["meters"]["lines"], 3);
    assert_eq!(report["meters"]["terminals"], 1);
    assert_eq!(report["meters"]["verifiedVersion"], false);
    let timeline = report["timeline"].as_array().unwrap();
    assert_eq!(timeline.len(), 3);
    assert_eq!(timeline[0]["kind"], "stepBegin");
    assert_eq!(timeline[1]["kind"], "stepEnd");
    assert!(timeline[0]["responseAlias"].is_null());
    assert_eq!(timeline[1]["responseAlias"], "r1");
    assert_eq!(timeline[2]["kind"], "usageRecord");
    assert!(timeline[2]["responseAlias"].is_null());
    for hidden in [
        "demo-",
        "synthetic-loop",
        "173568960",
        "wire.jsonl",
        "0.1-test",
        "/Users/",
    ] {
        assert!(!report.to_string().contains(hidden));
    }
}

#[test]
fn over_budget_run_cannot_publish_a_truncated_evidence_report() {
    use agent_usage_monitor::observation::Error;
    let file = Sample::new("wire.jsonl");
    let mut follow = Follow::start(Tool::Kimi, &file.0, "test").unwrap();
    file.append(&"invalid\n".repeat(513));
    assert_eq!(follow.poll(), Err(Error::TooLarge));
    assert_eq!(follow.poll(), Err(Error::TooLarge));
    assert!(matches!(follow.finish(), Err(Error::TooLarge)));
}

#[test]
fn comparable_times_use_the_run_origin_and_complete_line_read_instead_of_mtime() {
    use std::time::{SystemTime, UNIX_EPOCH};
    let file = Sample::new("wire.jsonl");
    let mut follow = Follow::start(Tool::Kimi, &file.0, "test").unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let step = |time| {
        serde_json::json!({
            "type":"context.append_loop_event", "time":time,"agentId":"agent-private",
            "event":{"type":"step.end", "turnId":"turn-private", "messageId":"m-private", "uuid":"u-private", "usage":{"output":474737}}
        })
    };
    file.append(&step(now).to_string());
    follow.poll().unwrap();
    file.append(&format!(
        "\n{}\n{}\n",
        step(now - 86400000),
        step(now + 86400000)
    ));
    follow.poll().unwrap();
    let doc = serde_json::to_value(follow.finish().unwrap()).unwrap();
    let points = doc["timeline"].as_array().unwrap();
    assert_eq!(points.len(), 3);
    assert_eq!(points[0]["timeBasis"], "inRun");
    assert!(
        points[0]["sourceTimeMs"].as_u64().unwrap()
            <= points[0]["firstReadTimeMs"].as_u64().unwrap()
    );
    assert_eq!(points[1]["timeBasis"], "beforeStart");
    assert_eq!(points[2]["timeBasis"], "afterRead");
    assert!(points[1]["sourceTimeMs"].is_null() && points[2]["sourceTimeMs"].is_null());
    for point in points {
        assert_eq!(point["responseAlias"], "r1");
        assert_eq!(point["hasOutput"], true);
    }
    for secret in ["-private", "474737", &now.to_string()] {
        assert!(!doc.to_string().contains(secret));
    }
}

#[test]
fn counter_resets_gaps_and_new_sessions_break_comparisons() {
    let file = Sample::new("rollout-synthetic.jsonl");
    let mut run = Follow::start(Tool::Codex, &file.0, "test").unwrap();
    let count = |second: u8, tokens: u64| {
        serde_json::json!({
            "type":"event_msg", "timestamp":format!("2025-01-01T00:00:{second:02}Z"),
            "payload":{"type":"token_count", "response_id":"private-response", "info":{"total_token_usage":{"output_tokens":tokens}}}
        })
    };
    file.append(&format!(
        "{}\n{}\n{}\n",
        count(1, 87001),
        count(2, 87003),
        count(3, 7)
    ));
    run.poll().unwrap();
    file.append(&format!("bad input\n{}\n{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"private-thread\"}}}}\n{}\n", count(4, 9), count(5, 12)));
    run.poll().unwrap();
    let doc = serde_json::to_value(run.finish().unwrap()).unwrap();
    let p = doc["timeline"].as_array().unwrap();
    assert_eq!(p.len(), 7);
    assert_eq!(p[0]["responseAlias"], p[1]["responseAlias"]);
    assert_eq!(p[0]["segment"], p[1]["segment"]);
    assert_ne!(p[1]["segment"], p[2]["segment"]);
    assert_eq!(p[3]["kind"], "gap");
    assert_ne!(p[2]["segment"], p[4]["segment"]);
    assert_ne!(p[4]["segment"], p[6]["segment"]);
    assert_ne!(p[4]["responseAlias"], p[6]["responseAlias"]);
    for value in ["bad input", "private-", "87001", "87003", "2025-01"] {
        assert!(!doc.to_string().contains(value));
    }
}

#[test]
fn batch_read_time_is_shared_before_parsing_and_poll_coverage_includes_idle_rounds() {
    let file = Sample::new("wire.jsonl");
    let mut run = Follow::start(Tool::Kimi, &file.0, "test").unwrap();
    run.poll().unwrap();
    file.append(
        &format!(
            "{{\"type\":\"usage.record\",\"body\":\"{}\"}}\n",
            "a".repeat(128 * 1024)
        )
        .repeat(12),
    );
    run.poll().unwrap();
    let doc = serde_json::to_value(run.finish().unwrap()).unwrap();
    let points = doc["timeline"].as_array().unwrap();
    assert_eq!(points.len(), 12);
    assert!(
        points
            .iter()
            .all(|point| point["firstReadTimeMs"] == points[0]["firstReadTimeMs"])
    );
    assert_eq!(doc["polls"], 2);
    assert_eq!(doc["lastReadTimeMs"], points[0]["firstReadTimeMs"]);
    assert!(doc["maxPollGapMs"].as_u64().unwrap() <= doc["lastReadTimeMs"].as_u64().unwrap());
    assert!(!doc.to_string().contains("aaaaaaaa"));
}
