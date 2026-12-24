#![cfg(any(target_os = "macos", target_os = "linux"))]

use agent_usage_monitor::discovery::snapshot::{Client, read_history};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "error-snapshot-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn add(&self, file: &str, entries: &[Value]) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut target = fs::File::create_new(path).unwrap();
        for entry in entries {
            writeln!(&mut target, "{entry}").unwrap();
        }
    }
    fn errors(&self, client: Client) -> Value {
        let result = read_history(&self.0, client, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.coverage.unique, 0);
        assert!(!serde_json::to_string(&result).unwrap().contains("private"));
        serde_json::to_value(result.history.unwrap().errors).unwrap()
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn codex_uses_only_bound_terminal_evidence_and_never_recounts_archives() {
    let home = Home::new();
    let snapshot = [
        json!({"type":"session_meta","payload":{"id":"root","source":"desktop"}}),
        json!({"type":"event_msg","timestamp":"2026-02-01T18:00:00Z","payload":{"type":"task_complete","turn_id":"private-turn","error":{"codex_error_info":"usage_limit_exceeded","message":"HTTP 429 private"}}}),
        json!({"type":"event_msg","timestamp":"2026-02-01T18:00:00Z","payload":{"type":"turn_aborted","turn_id":"aborted","model":"gpt-5.4-mini","reason":"interrupted"}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"other-thread","thread_id":"elsewhere","error":{"code":429}}}),
        json!({"type":"event_msg","payload":{"type":"exec_command_end","turn_id":"tool","error":{"code":429}}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","error":{"code":429}}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"tool-failed","error":{"codex_error_info":"tool_failed"}}}),
    ];
    home.add(".codex/sessions/2026/02/01/rollout-main.jsonl", &snapshot);
    home.add(".codex/archived_sessions/rollout-mirror.jsonl", &snapshot);
    home.add(".codex/sessions/2026/02/01/rollout-fork.jsonl", &[
        json!({"type":"session_meta","payload":{"id":"fork","session_id":"fork","forked_from_id":"root","source":"vscode"}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"unowned","error":{"code":429}}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"parent","thread_id":"root","session_id":"root","error":{"code":429}}}),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"own","thread_id":"fork","session_id":"fork","model":"private-alias","error":{"code":429}}}),
    ]);
    assert_eq!(
        home.errors(Client::Codex),
        json!([
            {"kind":"rate_limit","model": null,"date":null,"records":1},
            {"kind":"quota","model": null,"date":"2026-02-02","records":1},
            {"kind":"cancelled","model":"gpt-5.4-mini","date":"2026-02-02","records":1},
        ])
    );
}

#[test]
fn kimi_prefers_steps_over_turn_fallback_and_isolates_orphans() {
    let home = Home::new();
    let step = json!({"type":"context.append_loop_event","agentId":"main","time":1735689600000_i64,"event":{
        "type":"step.end","turnId":"t","uuid":"private-step","finishReason":"error",
        "model":"gpt-6.3-astra","error":{"details":{"statusCode":429},"message":"private"}}});
    let fallback = |id| json!({"type":"turn.ended","agentId":"main","turnId":id,"reason":"failed","error":{"details":{"statusCode":400}}});
    home.add(".kimi-code/sessions/wm_demo/session_A/agents/main/wire.jsonl", &[
        step.clone(), step.clone(), fallback("t"), fallback("unmetered"),
        json!({"type":"turn.cancel","agentId":"main","turnId":"action","reason":"user_cancelled"}),
        json!({"type":"context.append_loop_event","agentId":"main","event":{"type":"step.end","turnId":"cancel","uuid":"e","finishReason":"interrupted"}}),
    ]);
    let mut orphan = step;
    orphan["agentId"] = json!("child");
    home.add(
        ".kimi-code/sessions/wm_demo/session_A/agents/child/wire.jsonl",
        &[orphan],
    );
    assert_eq!(
        home.errors(Client::Kimi),
        json!([
            {"kind":"cancelled","model":null,"date":null,"records":1},
            {"kind":"other","model":null,"date":null,"records":1},
            {"kind":"rate_limit","model":"gpt-6.3-astra","date":"2025-01-01","records":1}
        ])
    );
}

#[test]
fn planner_requires_request_scope_and_drops_conflicting_replays_and_rejected_files() {
    let home = Home::new();
    let event = |id, message: &str| {
        json!({
            "type":"PLANNER_RESPONSE","source":"MODEL","status":"ERROR","step_index":id,
            "created_at":"2026-02-01T01:00:00Z","model":"gemini-4-neon-xhigh","error":message
        })
    };
    let file = ".gemini/antigravity/brain/demo/.system_generated/logs/transcript.jsonl";
    home.add(file, &[
        event(1,"HTTP 429 private"), event(1,"HTTP 429 private"),
        event(2,"context canceled"), event(2,"HTTP 429"),
        event(3,"HTTP 429 Individual quota reached."),
        json!({"type":"PLANNER_RESPONSE","source":"MODEL","status":"ERROR","step_index":7,
            "created_at":"2026-02-01T01:00:00Z","model":"gemini-helium-medium","error":"HTTP 429"}),
        json!({"type":"GENERIC","source":"MODEL","status":"ERROR","step_index":4,"error":"HTTP 429"}),
        json!({"type":"PLANNER_RESPONSE","source":"TOOL","status":"ERROR","step_index":5,"error":"HTTP 429"}),
        json!({"type":"PLANNER_RESPONSE","source":"MODEL","status":"ERROR","conversationId":"private","step_index":6,"error":"HTTP 429"}),
    ]);
    home.add(
        &file.replace("/demo/", "/rejected/"),
        &[event(8, "private"), json!({"client":"antigravity_ide"})],
    );
    assert_eq!(
        home.errors(Client::AntigravityApp),
        json!([
            {"kind":"rate_limit","model":"gemini-4-helium-medium","date":"2026-02-01","records":1},
            {"kind":"quota","model":"gemini-4-neon-xhigh","date":"2026-02-01","records":1},
            {"kind":"rate_limit","model":"gemini-4-neon-xhigh","date":"2026-02-01","records":1},
        ])
    );
}
