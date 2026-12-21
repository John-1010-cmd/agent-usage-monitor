#![cfg(unix)]
use agent_usage_monitor::{monitor::Tool, observation::inspect_set};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

struct Inputs(PathBuf);
impl Drop for Inputs {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn inspect(tool: Tool, files: &[&str]) -> Value {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "relations-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let inputs = Inputs(dir);
    let mut paths = Vec::new();
    for (i, lines) in files.iter().enumerate() {
        let folder = inputs.0.join(i.to_string());
        fs::create_dir(&folder).unwrap();
        let path = folder.join(match tool {
            Tool::Kimi => "wire.jsonl",
            Tool::Codex => "rollout-synthetic.jsonl",
            Tool::Claude | Tool::AntigravityApp | Tool::AntigravityIde => unreachable!(),
        });
        fs::write(&path, lines).unwrap();
        paths.push(path);
    }
    let refs: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
    serde_json::to_value(inspect_set(tool, &refs, "test").unwrap()).unwrap()
}

#[test]
fn codex_reports_only_counts_and_keeps_each_meter_observation() {
    let left = include_str!("fixtures/b2/rollout-synthetic.jsonl");
    let right = left.replace("\"usage\":", "\"token_usage\":");
    let report = inspect(Tool::Codex, &[left, &right]);
    assert_eq!(report["files"][0]["meters"]["lines"], 6);
    assert_eq!(report["files"][1]["meters"]["lines"], 6);
    assert_eq!(
        report["comparison"],
        json!({
            "records": 4, "keyedRecords": 4, "distinctKeys": 1,
            "repeatedKeys": 1, "crossFileKeys": 1, "matchingKeys": 1,
            "crossFile": {"matching":1, "conflicting":0, "inconclusive":0,
                          "sameMeters":1, "sameModels":1, "sameDurations":0},
            "conflictingKeys": 0, "inconclusiveKeys": 0, "contexts": 1,
            "parentReferences": 0, "linkedParents": 0, "ambiguousParents": 0
        })
    );
}

fn step(id: &str) -> Value {
    json!({
        "type":"context.append_loop_event", "sessionId":"sample", "agentId":"worker",
        "time":1735689602000_u64,
        "event":{"type":"step.end", "turnId":"turn", "messageId":"msg", "uuid":id,
            "model":"synthetic-k", "llmStreamDurationMs":2000, "usage":{"output":0}}
    })
}

#[test]
fn kimi_only_matches_complete_evidence_and_never_pairs_unkeyed_steps() {
    let mut lines = include_str!("fixtures/b2/wire.jsonl").to_owned(); // repeated without session
    for missing in ["model", "usage", "uuid"] {
        let mut row = step(missing);
        row["event"].as_object_mut().unwrap().remove(missing);
        lines.push_str(&format!("{row}\n{row}\n"));
    }
    let mut partial = step("partial");
    let mut other = partial.clone();
    partial["event"]["usage"]["inputCacheCreation"] = json!(0);
    lines.push_str(&format!("{partial}\n{other}\n"));
    other["event"]["uuid"] = json!("known-zero");
    lines.push_str(&format!("{other}\n{other}\n{}\n", step("single")));
    let report = inspect(Tool::Kimi, &[&lines]);
    assert_eq!(
        report["comparison"],
        json!({
            "records": 13, "keyedRecords": 11, "distinctKeys": 6,
            "repeatedKeys": 5, "crossFileKeys": 0, "matchingKeys": 1,
            "crossFile": {"matching":0, "conflicting":0, "inconclusive":0,
                          "sameMeters":0, "sameModels":0, "sameDurations":0},
            "conflictingKeys": 0, "inconclusiveKeys": 4, "contexts": 1,
            "parentReferences": 0, "linkedParents": 0, "ambiguousParents": 0
        })
    );
}

#[test]
fn any_known_disagreement_overrides_gaps_and_replays_in_any_order() {
    let mut sparse = String::new();
    let mut left = String::new();
    let mut right = String::new();
    for (field, a, b) in [
        ("/sessionId", json!("a"), json!("b")),
        ("/event/model", json!("one"), json!("two")),
        ("/event/llmStreamDurationMs", json!(100), json!(101)),
        ("/event/usage/inputOther", json!(0), json!(1)),
        ("/event/usage/inputCacheRead", json!(0), json!(1)),
        ("/event/usage/output", json!(0), json!(1)),
        ("/event/usage/inputCacheWrite", json!(0), json!(1)),
        ("/event/usage/inputCacheCreation", json!(0), json!(1)),
    ] {
        let mut row = step(field);
        let (object, name) = field.rsplit_once('/').unwrap();
        row.pointer_mut(object)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(name);
        sparse.push_str(&format!("{row}\n"));
        row.pointer_mut(object).unwrap()[name] = a;
        left.push_str(&format!("{row}\n{row}\n"));
        row.pointer_mut(object).unwrap()[name] = b;
        right.push_str(&format!("{row}\n"));
    }
    let report = inspect(Tool::Kimi, &[&sparse, &left, &right]);
    let counts = &report["comparison"];
    assert_eq!(counts["conflictingKeys"], 8);
    assert_eq!(counts["repeatedKeys"], 8);
    assert_eq!(counts["crossFileKeys"], 8);
    assert_eq!(counts["matchingKeys"], 0);
    assert_eq!(counts["inconclusiveKeys"], 0);
    assert_eq!(
        *counts,
        inspect(Tool::Kimi, &[&right, &left, &sparse])["comparison"]
    );
}

#[test]
fn kimi_links_each_child_once_and_only_to_an_observed_agent_in_its_session() {
    let mut child = step("child");
    child["parentAgentId"] = json!("root");
    let mut orphan = step("orphan");
    orphan["sessionId"] = json!("other-session");
    orphan["parentAgentId"] = json!("root");
    let mut parent = step("root");
    parent["agentId"] = json!("root");
    let first = format!("{child}\n{orphan}\n");
    let second = format!("{child}\n{parent}\n");
    let report = inspect(Tool::Kimi, &[&first, &second]);
    let counts = &report["comparison"];
    assert_eq!(counts["contexts"], 3);
    assert_eq!(counts["parentReferences"], 2);
    assert_eq!(counts["linkedParents"], 1);
    assert_eq!(counts["ambiguousParents"], 0);
    assert_eq!(
        *counts,
        inspect(Tool::Kimi, &[&second, &first])["comparison"]
    );
}

fn header(id: &str, parent: &str) -> String {
    let row = json!({"type":"session_meta", "payload":{"id":id, "forked_from_id":parent}});
    format!("{row}\n")
}

#[test]
fn codex_rejects_self_links_cycles_and_conflicting_forks_per_child() {
    let left = [
        header("self", "self"),
        header("a", "b"),
        header("b", "c"),
        header("split", "root"),
        header("leaf", "branch"),
    ]
    .concat();
    let right = [
        header("c", "a"),
        header("split", "branch"),
        header("branch", "root"),
        header("root", ""),
        header("leaf", "branch"),
    ]
    .concat();
    let report = inspect(Tool::Codex, &[&left, &right]);
    let counts = &report["comparison"];
    assert_eq!(counts["contexts"], 8);
    assert_eq!(counts["parentReferences"], 7);
    assert_eq!(counts["ambiguousParents"], 5);
    assert_eq!(counts["linkedParents"], 2);
    assert_eq!(
        *counts,
        inspect(Tool::Codex, &[&right, &left])["comparison"]
    );
}

#[test]
fn codex_counts_both_meters_but_requires_a_response_id_turn_and_matching_header() {
    let mut row = json!({"type":"response_item", "timestamp":"2025-01-01T00:00:03Z",
        "payload":{"type":"synthetic_meter", "session_id":"thread", "thread_id":"thread",
        "model":"synthetic-c", "turn_id":"turn", "usage":{"output_tokens":1},
        "token_usage":{"output_tokens":1}}});
    let mut lines = header("thread", "");
    lines.push_str(&format!("{row}\n"));
    row["payload"]["response_id"] = json!("changed-turn");
    lines.push_str(&format!("{row}\n"));
    row["payload"]["turn_id"] = json!("next");
    lines.push_str(&format!("{row}\n"));
    row["payload"]["response_id"] = json!("wrong-thread");
    row["payload"]["thread_id"] = json!("other");
    lines.push_str(&format!("{row}\n"));
    row["payload"]["response_id"] = json!("missing-turn");
    row["payload"]["thread_id"] = json!("thread");
    row["payload"].as_object_mut().unwrap().remove("turn_id");
    lines.push_str(&format!("{row}\n"));
    let report = inspect(Tool::Codex, &[&lines]);
    let counts = &report["comparison"];
    assert_eq!(counts["records"], 10);
    assert_eq!(counts["keyedRecords"], 8);
    assert_eq!(counts["repeatedKeys"], 3);
    assert_eq!(counts["crossFileKeys"], 0);
    assert_eq!(counts["matchingKeys"], 0);
    assert_eq!(counts["conflictingKeys"], 1);
    assert_eq!(counts["inconclusiveKeys"], 2);
}

#[test]
fn cross_file_receipts_are_a_separate_denominator_from_same_file_repeats() {
    let local = step("local");
    let matched = step("matched");
    let conflict = step("conflict");
    let mut changed = conflict.clone();
    changed["event"]["usage"]["output"] = json!(1);
    let mut missing = step("no-context");
    missing.as_object_mut().unwrap().remove("sessionId");
    let first = format!("{local}\n{local}\n{matched}\n{conflict}\n{missing}\n");
    let second = format!("{missing}\n{matched}\n{changed}\n");
    let report = inspect(Tool::Kimi, &[&first, &second]);
    let counts = &report["comparison"];
    assert_eq!(counts["repeatedKeys"], 4);
    assert_eq!(counts["matchingKeys"], 2);
    assert_eq!(counts["crossFileKeys"], 3);
    assert_eq!(
        counts["crossFile"],
        json!({
            "matching":1, "conflicting":1, "inconclusive":1,
            "sameMeters":2, "sameModels":3, "sameDurations":3
        })
    );
    assert_eq!(
        *counts,
        inspect(Tool::Kimi, &[&second, &first])["comparison"]
    );
}
