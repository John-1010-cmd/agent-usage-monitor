use agent_usage_monitor::{
    sync::Source,
    usage_snapshot::{History, Report, analyze},
};
use serde_json::{Value, json};

fn sequence() -> Vec<Value> {
    vec![
        json!({"type":"session_meta","payload":{"id":"private-thread","source":"desktop"}}),
        json!({"type":"event_msg","timestamp":"2025-01-01T00:00:02.002Z","payload":{
            "type":"item_completed","thread_id":"private-thread","turn_id":"private-turn",
            "started_at_ms":1735689600000_i64,"completed_at_ms":1735689602000_i64,
            "content_token_count":120,"item":{"type":"AgentMessage","id":"private-item",
            "phase":"final_answer","content":["private-content"]}}}),
        json!({"type":"response_item","timestamp":"2025-01-01T00:00:02.003Z","payload":{
            "type":"message","role":"assistant","id":"private-item","phase":"final_answer",
            "status":"completed","content":["private-content"]}}),
        json!({"type":"token_usage_record","timestamp":"2025-01-01T00:00:02.005Z","payload":{
            "thread_id":"private-thread","session_id":"private-thread","turn_id":"private-turn",
            "response_id":"private-response","model":"gpt-6.3-astra","usage":{
            "input_tokens":5000,"cached_input_tokens":2000,"output_tokens":200,
            "reasoning_output_tokens":69,"total_tokens":5200}}}),
    ]
}

fn report(files: &[&[Value]]) -> Report {
    let data: Vec<String> = files
        .iter()
        .map(|rows| rows.iter().map(|row| format!("{row}\n")).collect())
        .collect();
    let chunks: Vec<_> = data.iter().map(String::as_bytes).collect();
    analyze(Source::Codex, &chunks).unwrap()
}

fn assert_unmeasured(report: Report, meters: u32) {
    assert_eq!(report.eligible_keys, meters);
    assert_eq!(report.fields[2].sum, Some(200 * u128::from(meters)));
    let (buckets, events) = report.breakdown.into_parts();
    assert!(buckets.iter().all(|b| b.content.is_none()));
    assert!(events.iter().all(|e| e.content.is_none()));
}

#[test]
fn message_tokens_and_item_interval_survive_replay_without_inflating_meter() {
    let rows = sequence();
    let r = report(&[&rows, &rows]);
    assert_eq!((r.eligible_keys, r.repeated_rows), (1, 1));
    assert_eq!(r.fields[2].sum, Some(200));
    let (buckets, events) = r.breakdown.into_parts();
    assert_eq!((buckets.len(), events.len()), (1, 1));
    let b = &buckets[0];
    assert_eq!(b.timed, 0);
    let c = b.content.as_ref().unwrap();
    assert_eq!(c.timed, 1);
    assert_eq!(c.aggregate_only, 0);
    assert_eq!(
        (&*c.tokens, &*c.ms, &*c.peak_tenths),
        ("120", "2000", "600")
    );
    assert_eq!(events[0].generation_ms, None);
    assert!(!events[0].multi_response_turn);
    assert!(
        serde_json::to_value(&events[0])
            .unwrap()
            .get("multiResponseTurn")
            .is_none()
    );
    let e = events[0].content.as_ref().unwrap();
    assert_eq!((&*e.tokens, &*e.ms), ("120", "2000"));
    assert!(
        !serde_json::to_string(&(buckets, events))
            .unwrap()
            .contains("private-")
    );
}

#[test]
fn independent_response_time_is_never_replaced_by_partial_message_time() {
    let mut rows = sequence();
    rows[3]["payload"]["generation_duration_ms"] = json!(4500);
    let buckets = report(&[&rows]).breakdown.rows();
    let b = &buckets[0];
    assert_eq!(b.timed_output.as_deref(), Some("200"));
    assert_eq!(b.generation_ms.as_deref(), Some("4500"));
    assert_eq!(b.content.as_ref().unwrap().tokens, "120");
}

#[test]
fn ambiguous_replays_and_reused_message_ids_remove_only_content_speed() {
    let rows = sequence();
    let mut other = rows.clone();
    other[1]["payload"]["content_token_count"] = json!(121);
    for files in [[&rows[..], &other[..]], [&other[..], &rows[..]]] {
        assert_unmeasured(report(&files), 1);
    }
    other[3]["payload"]["response_id"] = json!("different-response");
    for files in [[&rows[..], &other[..]], [&other[..], &rows[..]]] {
        assert_unmeasured(report(&files), 2);
    }
    let mut rename = rows.clone();
    rename[1]["payload"]["item"]["id"] = json!("different-item");
    rename[2]["payload"]["id"] = json!("different-item");
    assert_unmeasured(report(&[&rows, &rename, &other]), 2);
}

#[test]
fn broken_link_unknown_units_or_delayed_meter_do_not_change_usage() {
    for (i, path, value) in [
        (1, "/payload/item/type", json!("Reasoning")),
        (1, "/payload/item/id", json!("wrong-item")),
        (1, "/payload/item/phase", json!("commentary")),
        (1, "/payload/turn_id", json!("wrong-turn")),
        (1, "/payload/thread_id", json!("wrong-thread")),
        (1, "/payload/started_at_ms", json!(1735689600)),
        (1, "/payload/started_at_ms", json!(1735689601001_i64)),
        (1, "/payload/completed_at_ms", json!(i64::MIN)),
        (1, "/payload/content_token_count", json!(-1)),
        (1, "/payload/content_token_count", json!("120")),
        (1, "/payload/content_token_count", json!(0)),
        (1, "/payload/content_token_count", json!(132)),
        (2, "/payload/status", json!("incomplete")),
        (2, "/payload/role", json!("system")),
        (2, "/timestamp", json!("2025-01-01T00:00:02.001Z")),
        (3, "/timestamp", json!("2025-01-01T00:00:02.251Z")),
    ] {
        let mut rows = sequence();
        *rows[i].pointer_mut(path).unwrap() = value;
        assert_unmeasured(report(&[&rows]), 1);
    }
    let mut rows = sequence();
    rows.insert(
        3,
        json!({"type":"response_item","payload":{"type":"function_call"}}),
    );
    assert_unmeasured(report(&[&rows]), 1);
}

#[test]
fn missing_rows_and_files_cannot_be_bridged() {
    let rows = sequence();
    assert_unmeasured(report(&[&rows[..3], &rows[3..]]), 1);
    for gap in [1, 2] {
        let mut history = History::new(Source::Codex).unwrap();
        let mut stage = history.stage();
        for (i, row) in rows.iter().enumerate() {
            stage.push(row.to_string().as_bytes());
            if i == gap {
                stage.invalid();
            }
        }
        history.commit(stage);
        assert_unmeasured(history.finish(), 1);
    }
}

#[test]
fn same_turn_multiple_responses_only_contribute_to_the_matching_model() {
    let rows = sequence();
    let mut other = vec![rows[0].clone(), rows[3].clone()];
    other[1]["payload"]["response_id"] = json!("second");
    for files in [[&rows[..], &other[..]], [&other[..], &rows[..]]] {
        let r = report(&files);
        assert_eq!(r.eligible_keys, 2);
        let (buckets, events) = r.breakdown.into_parts();
        let sample = buckets[0].content.as_ref().unwrap();
        assert_eq!((sample.timed, sample.aggregate_only), (1, 1));
        assert_eq!(sample.tokens, "120");
        assert!(events.iter().all(|event| event.content.is_none()));
        assert!(events.iter().all(|event| event.multi_response_turn));
        assert_eq!(
            serde_json::to_value(&events[0]).unwrap()["multiResponseTurn"],
            true
        );
    }
    for different in [
        json!("gpt-5.4-mini"),
        json!("other-provider/gpt-6.3-astra"),
        Value::Null,
    ] {
        other[1]["payload"]["model"] = different;
        assert_unmeasured(report(&[&rows, &other]), 2);
        assert_unmeasured(report(&[&other, &rows]), 2);
    }
    other[1]["payload"]["turn_id"] = json!("another-turn");
    assert_eq!(
        report(&[&rows, &other])
            .breakdown
            .into_parts()
            .1
            .iter()
            .filter(|e| e.content.is_some())
            .count(),
        1
    );
    other[1]["payload"]["turn_id"] = json!("private-turn");
    other[1]["payload"]["response_id"] = Value::Null;
    assert_unmeasured(report(&[&rows, &other]), 1);
}

#[test]
fn multi_response_reason_does_not_hide_direct_generation_or_leak_a_shared_clock() {
    let mut rows = sequence();
    rows[3]["payload"]["generation_duration_ms"] = json!(2000);
    let mut second = rows[3].clone();
    second["payload"]["response_id"] = json!("private-second");
    second["payload"]
        .as_object_mut()
        .unwrap()
        .remove("generation_duration_ms");
    second["payload"]["time_to_first_token_ms"] = json!(350);
    rows.push(second);
    let (buckets, events) = report(&[&rows, &rows]).breakdown.into_parts();
    assert_eq!(buckets[0].timed, 1);
    assert_eq!(buckets[0].content.as_ref().unwrap().aggregate_only, 1);
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.content.is_none()));
    let direct = events.iter().find(|e| e.generation_ms.is_some()).unwrap();
    assert!(!direct.multi_response_turn);
    let other = events.iter().find(|e| e.multi_response_turn).unwrap();
    assert_eq!(other.first_ms.as_deref(), Some("350"));
    assert!(other.generation_ms.is_none());
    assert!(!serde_json::to_string(&events).unwrap().contains("private-"));
}

#[test]
fn content_cannot_be_moved_to_tomorrows_meter_or_a_family_label() {
    let mut rows = sequence();
    rows[1]["payload"]["started_at_ms"] = json!(1735747197999_i64);
    rows[1]["payload"]["completed_at_ms"] = json!(1735747199999_i64);
    for row in rows.iter_mut().skip(1) {
        row["timestamp"] = json!("2025-01-01T16:00:00.001Z");
    }
    assert_unmeasured(report(&[&rows]), 1);
    let mut rows = sequence();
    rows[3]["payload"]["model"] = json!("gpt-6.3-secret");
    assert_unmeasured(report(&[&rows]), 1);
}
