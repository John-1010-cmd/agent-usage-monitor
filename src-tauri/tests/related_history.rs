#![cfg(any(target_os = "macos", target_os = "linux"))]

//! Independent full-history regression fixtures. All inputs are disposable
//! JSONL files rooted in Cargo's test directory, never the process HOME.
use agent_usage_monitor::discovery::snapshot::{Client, Snapshot, read_history};
use serde_json::{Value, json};
use std::{
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "related-history-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => return Self(root),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("isolated history folder: {e}"),
            }
        }
    }
    fn write(&self, relative: &str, rows: &[Value]) {
        let file = self.0.join(relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut out = fs::File::create_new(file).unwrap();
        for row in rows {
            writeln!(&mut out, "{row}").unwrap();
        }
    }
    fn codex(&self, id: &str, rows: &[Value]) {
        self.write(
            &format!(".codex/sessions/2026/02/01/rollout-{id}.jsonl"),
            rows,
        );
    }
    fn kimi(&self, room: &str, agent: &str, rows: &[Value]) {
        self.write(
            &format!(".kimi-code/sessions/wm_synthetic/session_{room}/agents/{agent}/wire.jsonl"),
            rows,
        );
    }
    fn scan(&self, client: Client) -> Snapshot {
        let snap = read_history(&self.0, client, &AtomicBool::new(false)).unwrap();
        let envelope = serde_json::to_string(&snap).unwrap();
        assert!(!envelope.contains("private-") && !envelope.contains("wm_synthetic"));
        snap
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

const ROOT: &str = "private-root";
const WORKER: &str = "private-worker";
fn main_header() -> Value {
    json!({"type":"session_meta","payload":{"id":ROOT,"session_id":ROOT,"source":"vscode"}})
}
fn agent_header(session: &str, parent: &str) -> Value {
    json!({"type":"session_meta","payload":{"id":WORKER,"session_id":session,
        "parent_thread_id":parent,"source":{"subagent":{"thread_spawn":{"parent_thread_id":parent}}}}})
}
fn tokens(output: u64) -> Value {
    json!({"input_tokens":18,"cached_input_tokens":9,"output_tokens":output,
           "reasoning_output_tokens":1,"total_tokens":18+output})
}
fn response(thread: &str, session: &str, id: &str, output: u64) -> Value {
    json!({"type":"event_msg","timestamp":"2026-02-01T01:00:00Z",
        "payload":{"response_id":id,"thread_id":thread,"session_id":session,
        "usage":tokens(output),"model":"gpt-5.4-mini"}})
}

#[test]
fn unrelated_auxiliary_meters_cannot_change_another_threads_response() {
    for fork in [false, true] {
        let home = Home::new();
        let session = if fork { WORKER } else { ROOT };
        let header = if fork {
            json!({"type":"session_meta","payload":{"id":WORKER,"session_id":WORKER,
                "forked_from_id":ROOT,"source":"vscode"}})
        } else {
            agent_header(ROOT, ROOT)
        };
        let mirror = |id: &str| {
            json!({"type":"event_msg","payload":{
            "response_id":id,"token_usage":tokens(600),"model":"private-alias"}})
        };
        home.codex(
            "main",
            &[
                main_header(),
                response(ROOT, ROOT, "private-a", 3),
                mirror("private-b"),
            ],
        );
        home.codex(
            "sub",
            &[
                header,
                response(WORKER, session, "private-b", 7),
                mirror("private-a"),
            ],
        );
        let s = home.scan(Client::Codex);
        let h = s.history.as_ref().unwrap();
        assert_eq!((s.coverage.unique, s.coverage.conflicts), (2, 0));
        assert_eq!(
            (h.agent_keys, h.fork_keys),
            if fork { (0, 1) } else { (1, 0) }
        );
        assert_eq!(s.fields[2].sum.as_deref(), Some("10"));
        assert_eq!(h.breakdown.len(), 1);
        assert_eq!(h.breakdown[0].model.as_deref(), Some("gpt-5.4-mini"));
    }
}

fn step(agent: &str, output: u64) -> Value {
    json!({"type":"context.append_loop_event","agentId":agent,"time":1_735_747_200_000_i64,
        "event":{"type":"step.end","uuid":"private-step","turnId":"private-turn",
        "messageId":"private-msg","usage":{"output":output}}})
}
fn spawn() -> Value {
    json!({"type":"subagent.spawned","parentAgentId":"main","subagentId":WORKER})
}

#[test]
fn orphan_with_colliding_step_key_does_not_poison_valid_sibling_in_either_visit_order() {
    for (good, orphan) in [("a", "b"), ("b", "a")] {
        let home = Home::new();
        home.kimi(good, "main", &[spawn(), step("main", 3)]);
        home.kimi(good, WORKER, &[step(WORKER, 7)]);
        home.kimi(orphan, WORKER, &[step(WORKER, 800)]);
        let s = home.scan(Client::Kimi);
        let h = s.history.as_ref().unwrap();
        assert_eq!(
            (s.coverage.unique, s.coverage.conflicts, h.agent_keys),
            (2, 0, 1)
        );
        assert_eq!(s.fields[2].sum.as_deref(), Some("10"));
        assert!(h.held_rows > 0 || s.coverage.held > 0);
    }
}

#[test]
fn matching_folder_and_agent_do_not_override_explicit_kimi_session_mismatch() {
    for (notice_session, child_session, eligible) in [
        ("private-a", "private-a", true),
        ("private-b", "private-a", false),
        ("private-a", "private-b", false),
    ] {
        let home = Home::new();
        let mut parent = step("main", 3);
        parent["sessionId"] = json!("private-a");
        let mut notice = spawn();
        notice["sessionId"] = json!(notice_session);
        let mut child = step(WORKER, 7);
        child["sessionId"] = json!(child_session);
        home.kimi("private-a", "main", &[notice, parent]);
        home.kimi("private-a", WORKER, &[child]);
        let s = home.scan(Client::Kimi);
        let h = s.history.as_ref().unwrap();
        assert_eq!(h.agent_keys, u32::from(eligible));
        if eligible {
            assert_eq!(s.fields[2].sum.as_deref(), Some("10"));
        } else {
            assert!(h.held_rows > 0 || s.coverage.held > 0 || s.coverage.conflicts > 0);
            assert!(matches!(s.fields[2].sum.as_deref(), None | Some("3")));
        }
    }
}

#[test]
fn archived_worker_proof_must_match_both_session_and_parent() {
    for (session, parent, same) in [
        (ROOT, ROOT, true),
        ("private-different", ROOT, false),
        (ROOT, "private-other-parent", false),
    ] {
        let home = Home::new();
        home.codex(
            "main",
            &[main_header(), response(ROOT, ROOT, "private-a", 3)],
        );
        home.codex(
            "worker",
            &[
                agent_header(ROOT, ROOT),
                response(WORKER, ROOT, "private-b", 7),
            ],
        );
        home.write(
            ".codex/archived_sessions/rollout-copy.jsonl",
            &[
                agent_header(session, parent),
                response(WORKER, session, "private-b", 7),
            ],
        );
        let s = home.scan(Client::Codex);
        let h = s.history.as_ref().unwrap();
        assert_eq!(h.agent_keys, u32::from(same));
        if same {
            assert_eq!((s.coverage.repeated, s.coverage.unique), (1, 2));
            assert_eq!(s.fields[2].sum.as_deref(), Some("10"));
        } else {
            assert_eq!(s.coverage.unique, 1);
            assert_eq!(s.fields[2].sum.as_deref(), Some("3"));
            assert!(s.coverage.conflicts > 0 || h.held_rows > 0 || s.coverage.held > 0);
        }
    }
}

#[test]
fn camel_case_fork_claim_cannot_hide_a_contradictory_worker_parent() {
    for key in ["forkedFromId", "forked_from_id"] {
        let home = Home::new();
        let mut header = agent_header(ROOT, ROOT);
        header["payload"][key] = json!("private-different");
        home.codex("worker", &[header, response(WORKER, ROOT, "private-b", 7)]);
        let s = home.scan(Client::Codex);
        assert_eq!((s.coverage.held, s.coverage.unique), (1, 0));
        assert_eq!(s.history.unwrap().agent_keys, 0);
        assert_eq!(s.fields[2].sum, None);
    }
}

#[test]
fn timing_conflicts_do_not_duplicate_or_remove_verified_tokens() {
    let home = Home::new();
    let mut row = step("main", 9);
    row["event"]["model"] = json!("gpt-6.3-astra");
    row["event"]["llmStreamDurationMs"] = json!(1500);
    row["event"]["llmFirstTokenLatencyMs"] = json!(240);
    let mut replay = row.clone();
    replay["event"]["llmFirstTokenLatencyMs"] = json!(300);
    home.kimi("timed", "main", &[row, replay]);
    let snap = home.scan(Client::Kimi);
    let history = snap.history.unwrap();
    assert_eq!(snap.coverage.unique, 1);
    assert_eq!(history.events.len(), 1);
    assert_eq!(history.events[0].model.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(history.events[0].generation_ms.as_deref(), Some("1500"));
    assert_eq!(history.events[0].values[2].as_deref(), Some("9"));
    assert_eq!(history.events[0].first_ms, None);
    assert_eq!(history.breakdown[0].first_count, 0);
    assert_eq!(history.breakdown[0].peak_tenths.as_deref(), Some("60"));
}

#[test]
fn conflicting_codex_timestamps_keep_day_but_never_invent_request_time() {
    let home = Home::new();
    let row = response(ROOT, ROOT, "private-id", 21);
    let mut replay = row.clone();
    replay["timestamp"] = json!("2026-02-01T01:01:00Z");
    home.codex("different-times", &[main_header(), row, replay]);
    let snapshot = home.scan(Client::Codex);
    let history = snapshot.history.unwrap();
    assert_eq!(snapshot.coverage.unique, 1);
    assert!(history.events.is_empty());
    assert_eq!(history.breakdown[0].date.as_deref(), Some("2026-02-01"));
    assert_eq!(history.breakdown[0].fields[2].sum.as_deref(), Some("21"));
}
