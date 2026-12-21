use agent_usage_monitor::{sync::Source, usage_snapshot::analyze};
use serde_json::{Value, json};

fn step() -> Value {
    json!({"type":"context.append_loop_event","agentId":"main","time":1735747200000_i64,
       "event":{"type":"step.end","turnId":"0","step":1,"uuid":"private-step","messageId":"private-message",
                "usage":{"inputOther":5,"inputCacheRead":8,"output":9}}})
}

fn end(model: &str) -> Value {
    json!({"type":"turn.ended","turnId":0,"agentId":"main",
        "modelSteps":[{"step":1,"model":model}]})
}

fn request(model: &str) -> Value {
    json!({"type":"llm.request","agentId":"main","turnStep":"0.1","kind":"loop","model":model})
}

fn snapshot(source: Source, files: &[&[Value]]) -> (Vec<Option<String>>, u32, Option<u128>) {
    let data: Vec<String> = files
        .iter()
        .map(|rows| rows.iter().map(|r| format!("{r}\n")).collect())
        .collect();
    let bytes: Vec<&[u8]> = data.iter().map(|s| s.as_bytes()).collect();
    let result = analyze(source, &bytes).unwrap();
    let (buckets, events) = result.breakdown.into_parts();
    assert!(!serde_json::to_string(&events).unwrap().contains("private"));
    assert!(!serde_json::to_string(&buckets).unwrap().contains("private"));
    let names = buckets.into_iter().map(|b| b.model).collect();
    (names, result.eligible_keys, result.fields[2].sum)
}

fn check(rows: &[Value], name: Option<&str>) {
    let expected = (vec![name.map(str::to_owned)], 1, Some(9));
    assert_eq!(snapshot(Source::Kimi, &[rows]), expected);
    let reversed = rows.iter().rev().cloned().collect::<Vec<_>>();
    assert_eq!(snapshot(Source::Kimi, &[&reversed]), expected);
}

#[test]
fn actual_turn_step_has_precedence_over_loop_request_and_never_replaces_terminal_model() {
    let a = request("gemini-3.8-flash-high");
    let b = end("gpt-6.2-sol");
    check(
        &[step(), a.clone()],
        Some("requested-gemini-3.8-flash-high"),
    );
    check(
        &[a.clone(), b.clone(), step(), step(), b.clone()],
        Some("gpt-6.2-sol"),
    );
    check(
        &[a.clone(), request("gpt-6.1-sol"), step(), b.clone()],
        Some("gpt-6.2-sol"),
    );
    let mut direct = step();
    direct["event"]["model"] = json!("gpt-6.3-astra");
    check(
        &[a.clone(), b.clone(), direct.clone()],
        Some("gpt-6.3-astra"),
    );
    direct["event"]["model"] = json!("private-deployment");
    check(&[a, b, direct], None);
    check(&[step(), request("requested-gpt-6.1-sol")], None);
}

#[test]
fn conflicts_and_imprecise_or_foreign_labels_do_not_attribute_a_step() {
    let good = end("gpt-6.2-sol");
    check(&[step(), good.clone(), end("gpt-6.3-astra")], None);
    check(
        &[step(), request("gpt-6.1-sol"), request("gpt-6.2-sol")],
        None,
    );
    for (key, value) in [
        ("agentId", json!("worker")),
        ("sessionId", json!("other")),
        ("turnId", json!(9)),
        ("turnId", json!("00")),
    ] {
        let mut other = good.clone();
        other[key] = value;
        check(&[step(), other], None);
    }
    for value in ["1.0", "00.1", "0.01", "0.-1", "0.1.0"] {
        let mut other = request("gpt-6.1-sol");
        other["turnStep"] = json!(value);
        check(&[step(), other], None);
    }
    let mut duplicate = step();
    duplicate["event"]["step"] = json!(2);
    check(&[step(), duplicate, good.clone()], None);
    let mut competing = step();
    competing["event"]["uuid"] = json!("private-other");
    assert_eq!(
        snapshot(Source::Kimi, &[&[step(), competing, good.clone()]]),
        (vec![None], 2, Some(18))
    );
    assert_eq!(
        snapshot(Source::Kimi, &[&[step()], &[good]]),
        (vec![None], 1, Some(9))
    );
    let hint = json!({"type":"usage.record","agentId":"main","model":"gpt-6.3-astra",
        "usage":{"inputOther":5,"inputCacheRead":8,"output":9},"time":1735747200000_i64});
    check(&[step(), hint], None);
}

#[test]
fn conflicting_turn_model_evidence_is_not_revived_by_replay() {
    let a = end("gpt-6.2-sol");
    let b = end("gpt-6.3-astra");
    let first = [step(), a.clone(), b];
    let second = [step(), a];
    for files in [[&first[..], &second[..]], [&second[..], &first[..]]] {
        assert_eq!(snapshot(Source::Kimi, &files), (vec![None], 1, Some(9)));
    }
}

#[test]
fn codex_only_uses_on_meter_generation_and_first_token_time() {
    let mut meter = json!({"type":"token_usage_record","timestamp":"2025-01-01T00:00:00Z",
      "payload":{"response_id":"private-response","usage":{"input_tokens":10,"output_tokens":9,
      "cached_input_tokens":2,"reasoning_output_tokens":3,"total_tokens":19}}});
    let complete = json!({"type":"event_msg","payload":{"type":"task_complete","response_id":"private-response",
        "duration_ms":7000,"time_to_first_token_ms":1200}});
    let inspect = |steps: &[&Value]| {
        let file = steps.iter().map(|v| format!("{v}\n")).collect::<String>();
        let r = analyze(Source::Codex, &[file.as_bytes()]).unwrap();
        assert_eq!(r.eligible_keys, 1);
        let (_, mut events) = r.breakdown.into_parts();
        let e = events.pop().unwrap();
        (e.generation_ms, e.first_ms)
    };
    assert_eq!(inspect(&[&meter, &complete]), (None, None));
    meter["payload"]["generation_duration_ms"] = json!(2000);
    meter["payload"]["time_to_first_token_ms"] = json!(800);
    assert_eq!(
        inspect(&[&meter, &complete]),
        (Some("2000".to_owned()), Some("800".to_owned()))
    );
    let mut replay = meter.clone();
    replay["payload"]["generation_duration_ms"] = json!(3000);
    assert_eq!(inspect(&[&meter, &replay]), (None, Some("800".to_owned())));
    replay["payload"]["time_to_first_token_ms"] = json!("malformed");
    assert_eq!(inspect(&[&replay]), (Some("3000".to_owned()), None));
    meter["type"] = json!("response.completed");
    assert_eq!(
        inspect(&[&meter]),
        (Some("2000".to_owned()), Some("800".to_owned()))
    );
    meter["type"] = json!("event_msg");
    assert_eq!(inspect(&[&meter]), (None, None));
}
