use super::*;

#[test]
fn nested_kimi_measurements_are_not_silent_success_or_assumed_to_be_flat_steps() {
    let run = Run::new();
    let begin = "{\"type\":\"context.append_loop_event\",\"event\":{\"type\":\"step.begin\"}}\n";
    let end = r#"{"type":"context.append_loop_event","time":123,"agentId":"test-agent","event":{"type":"step.end","turnId":"test-turn","messageId":"test-message","usage":{"inputOther":13,"inputCacheRead":2,"output":6},"llmStreamDurationMs":700}}"#;
    run.put("wire.jsonl", &format!("{begin}{end}\n"));
    run.put("chosen.jsonl", &codex_pair());
    let mut files = [
        run.kimi("wire.jsonl", "nested"),
        run.codex("chosen.jsonl", "other"),
    ];
    let report = sync_once(&run.ledger(), &mut files);
    assert_eq!(
        report.kimi.files[0].outcome,
        Outcome::Failed(Failure::RecordRejected {
            offset: begin.len() as u64
        })
    );
    assert_eq!(report.kimi.last_success_ms, None);
    assert_eq!(report.kimi.effects(), Default::default());
    assert_eq!(run.ledger().cursor("kimi", "nested").unwrap(), 0);
    assert_eq!(report.codex.effects().inserted, 1);
    assert_eq!(
        run.ledger()
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn response_level_codex_meters_cannot_be_silently_ignored_or_double_counted() {
    for (kind, field) in [
        ("event_msg", "token_usage"),
        ("synthetic_unmapped", "usage"),
    ] {
        let run = Run::new();
        let prefix = codex_pair();
        let extra = serde_json::json!({"type":kind, "payload": {
            "response_id":"private-sentinel", field:{"input_tokens": 42, "output_tokens": 17}
        }});
        run.put("rollout.jsonl", &format!("{prefix}{extra}\n"));
        let mut files = [
            run.codex("rollout.jsonl", "stream"),
            run.kimi("missing/wire.jsonl", "missing"),
        ];
        let result = sync_once(&run.ledger(), &mut files);
        assert_eq!(
            result.codex.files[0].outcome,
            Outcome::Failed(Failure::RecordRejected {
                offset: prefix.len() as u64
            })
        );
        assert_eq!(result.codex.last_success_ms, None);
        assert!(!format!("{result:?}").contains("private-sentinel"));
        assert_eq!(run.ledger().cursor("codex", "stream").unwrap(), 0);
        assert!(
            run.ledger()
                .get("codex", "synthetic-response-c")
                .unwrap()
                .is_none()
        );
        run.put("rollout.jsonl", &prefix);
        let retry = sync_once(&run.ledger(), &mut files);
        assert_eq!(retry.codex.effects().inserted, 1);
    }
}

#[test]
fn top_level_usage_cannot_be_acknowledged_as_only_a_model_hint() {
    let run = Run::new();
    run.put(
        "wire.jsonl",
        "{\"type\":\"usage.record\",\"model\":\"synthetic-model\",\"usage\":{\"output\":8}}\n",
    );
    let first = sync_once(&run.ledger(), &mut [run.kimi("wire.jsonl", "hint")]);
    assert_eq!(
        first.kimi.files[0].outcome,
        Outcome::Failed(Failure::RecordRejected { offset: 0 })
    );
    assert_eq!(first.kimi.confirmed_lines(), 0);
    assert_eq!(run.ledger().cursor("kimi", "hint").unwrap(), 0);
}
