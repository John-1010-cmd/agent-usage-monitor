#![cfg(unix)]
use agent_usage_monitor::{
    monitor::Tool,
    observation::{ArchiveSet, Error, FollowSet, inspect_set},
};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

struct Inputs(PathBuf);
impl Inputs {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "set-follow-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str, records: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, records).unwrap();
        path
    }
}
impl Drop for Inputs {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn append(path: &Path, records: &str) {
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(records.as_bytes())
        .unwrap();
}

#[test]
fn archive_compares_each_pinned_input_only_against_itself_without_exposing_keys() {
    let run = Inputs::new();
    let lines = include_str!("fixtures/b2/wire.jsonl");
    let old = lines.replace(
        r#""agentId":"worker""#,
        r#""sessionId":"s-private","agentId":"worker""#,
    );
    let paths = ["same", "model", "identity", "absent"]
        .map(|name| run.file(&format!("{name}/wire.jsonl"), &old));
    let selection = paths.each_ref().map(PathBuf::as_path);
    let probe = ArchiveSet::start(Tool::Kimi, &selection, "test").unwrap();
    fs::write(&paths[1], old.replace("synthetic-k", "hidden-model")).unwrap();
    fs::write(&paths[2], old.replace("step-a", "different-step")).unwrap();
    fs::write(&paths[3], lines).unwrap();
    let result = probe
        .finish_before(Instant::now() + Duration::from_secs(5))
        .unwrap();
    let data = serde_json::to_value(result).unwrap();
    let files = data["files"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    assert_eq!(files[0]["contentChanged"], false);
    assert_eq!(files[0]["keys"]["matching"], 1);
    assert_eq!(files[1]["keys"]["conflicting"], 1);
    assert_eq!(files[1]["keys"]["sameModels"], 0);
    assert_eq!(files[1]["keys"]["sameMeters"], 1);
    assert_eq!(files[2]["keys"]["before"], 1);
    assert_eq!(files[2]["keys"]["after"], 1);
    assert_eq!(files[2]["keys"]["shared"], 0);
    assert_eq!(files[3]["keys"]["inconclusive"], 1);
    for item in &files[1..] {
        assert_eq!(item["contentChanged"], true);
        assert_eq!(item["keys"]["matching"], 0);
        assert_eq!(item["before"]["terminals"], 2);
        assert_eq!(item["after"]["terminals"], 2);
    }
    let serialized = data.to_string();
    for secret in [
        "worker",
        "step-a",
        "different-step",
        "hidden-model",
        "s-private",
        ".jsonl",
        "digest",
    ] {
        assert!(!serialized.contains(secret));
    }
}

#[test]
fn archive_rejects_expiry_replacement_unsafe_members_and_independent_second_pass_limits() {
    let run = Inputs::new();
    let first = run.file("a/wire.jsonl", "");
    let last = run.file("b/wire.jsonl", "");
    let start = || ArchiveSet::start(Tool::Kimi, &[&first, &last], "test").unwrap();
    let future = || Instant::now() + Duration::from_secs(5);
    assert!(matches!(
        ArchiveSet::start(Tool::Codex, &[&first], "test"),
        Err(Error::Unsupported)
    ));
    assert!(ArchiveSet::start(Tool::Kimi, &[&first, &first], "test").is_err());
    assert!(start().finish_before(Instant::now()).is_err());
    let pinned = start();
    fs::rename(&last, last.with_extension("saved")).unwrap();
    fs::write(&last, "").unwrap();
    assert!(matches!(
        pinned.finish_before(future()),
        Err(Error::Changed)
    ));
    let capped = start();
    fs::write(&last, "bad\n".repeat(513)).unwrap();
    assert!(matches!(
        capped.finish_before(future()),
        Err(Error::TooLarge)
    ));
    fs::write(&last, "").unwrap();
    let capped = start();
    OpenOptions::new()
        .write(true)
        .open(&last)
        .unwrap()
        .set_len(2 * 1024 * 1024 + 1)
        .unwrap();
    assert!(matches!(
        capped.finish_before(future()),
        Err(Error::TooLarge)
    ));
}

#[test]
fn separate_baselines_and_poll_times_are_reported_in_selection_order() {
    let run = Inputs::new();
    let lines = include_str!("fixtures/b2/wire.jsonl");
    let left = run.file("left/wire.jsonl", lines);
    let right = run.file("right/wire.jsonl", "ignore");
    let mut set = FollowSet::start(Tool::Kimi, &[&left, &right], "test").unwrap();
    append(&left, lines);
    set.poll().unwrap();
    append(&right, "-rest\n{\"type\":\"usage.record\"}\n{");
    set.poll().unwrap();
    let report = serde_json::to_value(set.finish().unwrap()).unwrap();
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["meters"]["lines"], 4);
    assert_eq!(files[1]["meters"]["lines"], 1);
    assert_eq!(files[1]["meters"]["partialTail"], true);
    assert_eq!(files[0]["polls"], 2);
    assert_eq!(files[1]["polls"], 2);
    assert!(
        files[0]["lastReadTimeMs"].as_u64().unwrap()
            <= files[1]["lastReadTimeMs"].as_u64().unwrap()
    );
}

#[test]
fn inspection_has_no_live_times_and_rejects_excess_markers() {
    let run = Inputs::new();
    let path = run.file("wire.jsonl", &"bad\n".repeat(512));
    let doc = serde_json::to_value(inspect_set(Tool::Kimi, &[&path], "test").unwrap()).unwrap();
    assert_eq!(doc["files"][0]["meters"]["invalid"], 512);
    assert!(doc["files"][0].get("timeline").is_none());
    append(&path, "bad\n");
    assert!(matches!(
        inspect_set(Tool::Kimi, &[&path], "test"),
        Err(Error::TooLarge)
    ));
}

#[test]
fn follow_and_snapshot_compare_only_steps_read_in_their_own_run() {
    let run = Inputs::new();
    let data = include_str!("fixtures/b2/wire.jsonl");
    let first = run.file("a/wire.jsonl", data);
    let second = run.file("b/wire.jsonl", "");
    let paths = [first.as_path(), second.as_path()];
    let mut set = FollowSet::start(Tool::Kimi, &paths, "synthetic-test").unwrap();
    append(&second, data);
    set.poll().unwrap();
    let doc = serde_json::to_value(set.finish().unwrap()).unwrap();
    assert_eq!(doc["comparison"]["records"], 2);
    assert_eq!(doc["comparison"]["crossFileKeys"], 0);
    assert_eq!(doc["comparison"]["inconclusiveKeys"], 1);
    let snapshot =
        serde_json::to_value(inspect_set(Tool::Kimi, &paths, "synthetic-test").unwrap()).unwrap();
    assert_eq!(snapshot["comparison"]["records"], 4);
    assert_eq!(snapshot["comparison"]["crossFileKeys"], 1);
    assert_eq!(snapshot["comparison"]["matchingKeys"], 0);
    assert_eq!(snapshot["comparison"]["inconclusiveKeys"], 1);
}

#[test]
fn codex_requires_a_matching_header_in_each_observed_segment() {
    let run = Inputs::new();
    let data = include_str!("fixtures/b2/rollout-synthetic.jsonl");
    let first = run.file("rollout-active.jsonl", "");
    let second = run.file("rollout-fork.jsonl", "");
    let mut set = FollowSet::start(Tool::Codex, &[&first, &second], "test").unwrap();
    append(&first, data);
    let copied = data.replacen(
        "\"id\":\"thread-b2\"",
        "\"id\":\"child\",\"forked_from_id\":\"thread-b2\"",
        1,
    );
    append(&second, &copied);
    set.poll().unwrap();
    let doc = serde_json::to_value(set.finish().unwrap()).unwrap();
    let summary = &doc["comparison"];
    assert_eq!(summary["records"], 4);
    assert_eq!(summary["keyedRecords"], 4);
    assert_eq!(summary["crossFileKeys"], 1);
    assert_eq!(summary["matchingKeys"], 0);
    assert_eq!(summary["inconclusiveKeys"], 1);
    assert_eq!(summary["linkedParents"], 1);
    assert_eq!(
        doc["files"][1]["meters"]["codex"]["usage"]["matchingContext"],
        0
    );
}

#[test]
fn two_unrelated_first_responses_have_different_timeline_labels() {
    let run = Inputs::new();
    let a = run.file("a/wire.jsonl", "");
    let b = run.file("b/wire.jsonl", "");
    let mut set = FollowSet::start(Tool::Kimi, &[&a, &b], "test").unwrap();
    let data = include_str!("fixtures/b2/wire.jsonl");
    append(&a, data);
    append(&b, &data.replace("worker", "other-worker"));
    set.poll().unwrap();
    let doc = serde_json::to_value(set.finish().unwrap()).unwrap();
    assert_eq!(doc["comparison"]["crossFileKeys"], 0);
    let a = &doc["files"][0]["timeline"];
    let b = &doc["files"][1]["timeline"];
    assert_ne!(a[2]["responseAlias"], b[2]["responseAlias"]);
    assert_eq!(a[2]["responseAlias"], a[3]["responseAlias"]);
    assert_eq!(b[2]["responseAlias"], b[3]["responseAlias"]);
}

#[test]
fn a_kimi_session_change_keeps_colliding_step_keys_out_of_a_shared_timeline_alias() {
    let run = Inputs::new();
    let path = run.file("wire.jsonl", "");
    let mut set = FollowSet::start(Tool::Kimi, &[&path], "test").unwrap();
    let step = |session: &str| {
        serde_json::json!({
            "type":"context.append_loop_event", "sessionId":session, "agentId":"private-worker",
            "event":{"type":"step.end", "turnId":"t", "messageId":"m", "uuid":"u",
                     "model":"private-model", "usage":{"output":424242}}
        })
    };
    append(
        &path,
        &format!("{}\n{}\n", step("private-one"), step("private-two")),
    );
    set.poll().unwrap();
    let doc = serde_json::to_value(set.finish().unwrap()).unwrap();
    let points = &doc["files"][0]["timeline"];
    assert_ne!(points[0]["responseAlias"], points[1]["responseAlias"]);
    assert_eq!(doc["comparison"]["conflictingKeys"], 1);
    assert_eq!(doc["comparison"]["matchingKeys"], 0);
    for omitted in ["private-", "424242", "wire.jsonl"] {
        assert!(!doc.to_string().contains(omitted));
    }
}

#[test]
fn an_expired_poll_never_reads_another_member_or_publishes_earlier_results() {
    use std::time::Instant;
    let run = Inputs::new();
    let left = run.file("a/wire.jsonl", "");
    let right = run.file("b/wire.jsonl", "");
    let mut set = FollowSet::start(Tool::Kimi, &[&left, &right], "test").unwrap();
    append(&left, include_str!("fixtures/b2/wire.jsonl"));
    set.poll().unwrap();
    let expired = Instant::now();
    fs::remove_file(&left).unwrap();
    assert_eq!(set.poll_before(expired), Err(Error::Changed));
    assert_eq!(set.poll(), Err(Error::Changed));
    assert!(matches!(set.finish(), Err(Error::Changed)));
}
