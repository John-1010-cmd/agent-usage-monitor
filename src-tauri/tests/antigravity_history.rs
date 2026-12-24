#![cfg(unix)]

use agent_usage_monitor::{
    antigravity_history::{History, Report},
    sync::Source::{AntigravityApp as APP, AntigravityIde as IDE},
};
use serde_json::json;

fn add(history: &mut History, lines: &[&str]) {
    let mut file = history.stage();
    for line in lines {
        file.push(line.as_bytes());
    }
    history.commit(file);
}

fn read(lines: &[&str]) -> Report {
    let mut history = History::new(APP);
    add(&mut history, lines);
    history.finish()
}

fn google(id: &str, total: u64) -> String {
    json!({"source":"MODEL","timestamp":"2026-02-11T16:00:00Z","sessionId":"sensitive-session","payload":{"response":{
        "responseId":id,"modelVersion":"sensitive-model","usageMetadata":{
            "promptTokenCount":20,"cachedContentTokenCount":16,"toolUsePromptTokenCount":2,
            "candidatesTokenCount":8,"thoughtsTokenCount":4,"totalTokenCount":total
        },"candidates":[{"usageMetadata":{"promptTokenCount":999999}}]}}}).to_string()
}

#[test]
fn deduplicates_nested_google_responses_and_preserves_whole_token_accounting() {
    let row = google("sensitive-id", 34);
    let mut history = History::new(APP);
    add(&mut history, &[&row, &row]);
    add(&mut history, &[&row]);
    let report = history.finish();
    assert_eq!(
        (
            report.files,
            report.lines,
            report.eligible_keys,
            report.repeated_rows
        ),
        (2, 3, 1, 2)
    );
    assert_eq!(
        (
            report.with_usage,
            report.role_source,
            report.with_model,
            report.with_response
        ),
        (3, 3, 3, 3)
    );
    assert_eq!(
        report.fields.each_ref().map(|m| m.sum),
        [Some(22), Some(16), Some(12), Some(4), Some(34)]
    );
    assert_eq!(report.days["2026-02-12"].sum, Some(12));
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("sensitive")
    );
}

#[test]
fn snake_case_zero_unknown_and_generic_meter_conserve_totals() {
    let metadata = r#"{"response_id":"a","usage_metadata":{"prompt_token_count":10,"candidates_token_count":0,"total_token_count":10}}"#;
    let generic = r#"{"type":"response.completed","source":"assistant","payload":{"response_id":"b","usage":{"input_tokens":8,"cached_input_tokens":0,"output_tokens":3,"reasoning_output_tokens":2,"total_tokens":11}}}"#;
    let report = read(&[metadata, generic]);
    assert_eq!(report.eligible_keys, 2);
    assert_eq!(
        report.fields.each_ref().map(|m| (m.n, m.sum)),
        [
            (2, Some(18)),
            (1, Some(0)),
            (2, Some(3)),
            (1, Some(2)),
            (2, Some(21))
        ]
    );
    assert!(report.days.is_empty());
    let empty = read(&[metadata]);
    assert_eq!(empty.fields[2].sum, Some(0));
    assert_eq!(empty.fields[1].sum, None);
    assert_eq!(empty.fields[3].sum, None);
}

#[test]
fn no_transcribed_messages_counters_or_parent_aggregates() {
    let row = google("r", 34);
    let indirect = json!({"source":"user","content":serde_json::from_str::<serde_json::Value>(&row).unwrap(),"tools":[{"usage":{"output_tokens":50}}]}).to_string();
    for withheld in [
        row.replace("responseId", "invocationId"),
        row.replace("usageMetadata", "totalUsage"),
        row.replace("usageMetadata", "tokenUsage"),
        row.replace("usageMetadata", "cumulativeUsage"),
        row.replace("MODEL", "user"),
        row.replace("MODEL", "system"),
        row.replace("MODEL", "other"),
        row.replace(
            r#""source":"MODEL""#,
            r#""source":"MODEL","parentConversationId":"parent""#,
        ),
        row.replace(
            r#""source":"MODEL""#,
            r#""source":"MODEL","parentAgentId":"parent""#,
        ),
        row.replace(
            r#""source":"MODEL""#,
            r#""source":"MODEL","type":"usage.delta""#,
        ),
        row.replace(
            r#""source":"MODEL""#,
            r#""source":"MODEL","responseId":"different""#,
        ),
        indirect,
    ] {
        let report = read(&[&withheld]);
        assert_eq!(report.eligible_keys, 0, "{withheld}");
        assert!(report.fields.iter().all(|m| m.n == 0 && m.sum.is_none()));
    }
    let report = read(&[
        &row.replace("responseId", "invocationId"),
        &row.replace("usageMetadata", "cumulativeUsage"),
    ]);
    assert_eq!((report.missing_key, report.counter_rows), (1, 1));
}

#[test]
fn malformed_or_conflicting_replay_excludes_its_key_independently_of_order() {
    let good = google("r", 34);
    let other = google("other", 34);
    for bad in [
        google("r", 35),
        good.replace("sensitive-model", "other-model"),
        good.replace("sensitive-session", "other-session"),
        good.replace(
            r#""cachedContentTokenCount":16"#,
            r#""cachedContentTokenCount":21"#,
        ),
        good.replace(
            r#""cachedContentTokenCount":16"#,
            r#""cachedContentTokenCount":"16""#,
        ),
        good.replace(
            r#""candidatesTokenCount":8"#,
            r#""candidatesTokenCount":-1"#,
        ),
        good.replace(
            r#""candidatesTokenCount":8"#,
            r#""candidatesTokenCount":8,"candidatesTokenCount":1"#,
        ),
        good.replace(
            r#""candidatesTokenCount":8"#,
            r#""candidatesTokenCount":18446744073709551615"#,
        ),
    ] {
        for pair in [[&bad, &good], [&good, &bad]] {
            let mut h = History::new(APP);
            add(&mut h, &[pair[0], &other]);
            add(&mut h, &[pair[1]]);
            let report = h.finish();
            assert_eq!(
                (report.eligible_keys, report.excluded_keys),
                (1, 1),
                "{bad}"
            );
            assert_eq!(report.fields[2].sum, Some(12));
        }
    }
}

#[test]
fn wrong_client_or_changed_version_revokes_file_and_cannot_poison_other_files() {
    let good = google("r", 34);
    let bad = google("r", 35);
    for wrong in [
        r#"{"source":"antigravity_ide"}"#,
        r#"{"client":"codex"}"#,
        r#"{"clientVersion":"2.42.1"}"#,
        r#"{"payload":[],"client":"antigravity_ide"}"#,
        r#"{"usage":{"output":-1,"source":"antigravity_ide"}}"#,
    ] {
        let mut h = History::new(APP);
        add(&mut h, &[&good]);
        let mut file = h.stage();
        file.push(br#"{"clientVersion":"2.42.0"}"#);
        file.push(bad.as_bytes());
        file.push(wrong.as_bytes());
        assert!(file.rejected());
        h.commit(file);
        let mut ide = History::new(IDE).stage();
        ide.push(good.as_bytes());
        h.commit(ide);
        let report = h.finish();
        assert_eq!(
            (
                report.files,
                report.rejected_files,
                report.lines,
                report.eligible_keys
            ),
            (1, 2, 1, 1)
        );
    }
}

#[test]
fn all_files_are_streamed_and_ambiguous_dates_are_not_charted() {
    let mut h = History::new(IDE);
    for i in 0..40 {
        let mut f = h.stage();
        for _ in 0..520 {
            f.push(br#"{"source":"MODEL","type":"text"}"#);
        }
        f.invalid();
        f.push(google(&format!("r{i}"), 34).as_bytes());
        h.commit(f);
    }
    add(&mut h, &[&google("r0", 34).replace("02-11", "02-12")]);
    let report = h.finish();
    assert_eq!(
        (
            report.files,
            report.invalid,
            report.lines,
            report.eligible_keys
        ),
        (41, 40, 40 * 522 + 1, 40)
    );
    assert_eq!(report.days["2026-02-12"].n, 39);
    assert_eq!(report.fields[4].sum, Some(40 * 34));
}

fn native(step: u64, output: u64) -> String {
    json!({"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","created_at":"2026-02-11T16:00:00.001Z","step_index":step,"model":"private-model","input_tokens":7, "cache_read_tokens":83,"output_tokens":output,"content":"private-message"}).to_string()
}

#[test]
fn app_planner_names_stay_scoped_and_keep_replay_identity() {
    let row = |model| native(1, 5).replace("private-model", model);
    for (source, raw, expected) in [
        (APP, "gemini-helium", Some("gemini-4-helium")),
        (APP, "gemini-helium-medium", Some("gemini-4-helium-medium")),
        (APP, "gemini-4-helium-high", Some("gemini-4-helium-high")),
        (APP, "gemini-helium-private", None),
        (APP, "provider/gemini-helium-medium", None),
        (IDE, "gemini-helium-medium", None),
        (
            APP,
            "claude-opus-5-5-medium",
            Some("claude-opus-5-5-medium"),
        ),
        (APP, "claude-opus-5-5-high", Some("claude-opus-5-5-high")),
        (APP, "claude-opus-5-5", None),
        (APP, "claude-opus-5-5-low", None),
        (APP, "claude-opus-5-6-high", None),
        (APP, "claude-sonnet-5-5-high", None),
        (APP, "provider/claude-opus-5-5-medium", None),
        (IDE, "claude-opus-5-5-high", None),
    ] {
        let mut h = History::new(source);
        add_native(&mut h, "room", &[&row(raw)]);
        let report = h.finish();
        let rows = report.breakdown.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model.as_deref(), expected);
        assert_eq!(rows[0].fields[2].sum.as_deref(), Some("5"));
    }
    for raw in ["gemini-helium-medium", "claude-opus-5-5-high"] {
        let generic = google("r", 34).replace("sensitive-model", raw);
        assert_eq!(read(&[&generic]).breakdown.rows()[0].model, None);
    }
    let mut h = History::new(APP);
    add_native(
        &mut h,
        "room",
        &[&row("gemini-helium-medium"), &row("gemini-4-helium-medium")],
    );
    assert_eq!(h.finish().excluded_keys, 1);
}

#[test]
fn native_timing_only_attaches_to_deduplicated_completed_generation() {
    let row = native(1, 5).replace("private-model", "provider/Gemini-3-Pro-High");
    let timed = row.replace("\"status\":", "\"generation_duration_ms\":105,\"status\":");
    let mut h = History::new(APP);
    add_native(&mut h, "private-room", &[&row, &timed]);
    add_native(&mut h, "private-room", &[&timed, &native(2, 12)]);
    let report = h.finish();
    assert_eq!((report.eligible_keys, report.repeated_rows), (2, 2));
    let rows = report.breakdown.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].model, None);
    assert_eq!(rows[0].timed, 0);
    let bucket = &rows[1];
    assert_eq!(bucket.date.as_deref(), Some("2026-02-12"));
    assert_eq!(bucket.model.as_deref(), Some("gemini-3-pro-high"));
    assert_eq!((bucket.records, bucket.timed), (1, 1));
    assert_eq!(bucket.timed_output.as_deref(), Some("5"));
    assert_eq!(bucket.generation_ms.as_deref(), Some("105"));
    assert_eq!(bucket.fields[1].sum.as_deref(), Some("83"));
    assert_eq!(bucket.fields[4].sum, None);
    let text = serde_json::to_string(&rows).unwrap();
    assert!(!text.contains("private") && !text.contains("provider"));
}

#[test]
fn bad_or_conflicting_optional_generation_never_erases_the_meter() {
    let row = native(1, 10);
    let with = |fields: &str| row.replace("\"status\":", &format!("{fields},\"status\":"));
    let timed = with(r#""generationDurationMs":1000"#);
    for fields in [
        r#""generationDurationMs":2000"#,
        r#""generationDurationMs":"2000""#,
        r#""generation_duration_ms":-1"#,
        r#""generationDurationMs":1000,"generation_duration_ms":1500"#,
        r#""generationDurationMs":1000,"generationDurationMs":1500"#,
    ] {
        let other = with(fields);
        for pair in [[&timed, &other], [&other, &timed]] {
            let mut h = History::new(IDE);
            add_native(&mut h, "room", &[pair[0]]);
            add_native(&mut h, "room", &[pair[1]]);
            let report = h.finish();
            assert_eq!(report.eligible_keys, 1);
            assert_eq!(report.fields[2].sum, Some(10));
            let buckets = report.breakdown.rows();
            assert_eq!(buckets[0].timed, 0);
            assert_eq!(buckets[0].timed_output, None);
        }
    }
    let mut h = History::new(APP);
    add_native(
        &mut h,
        "room",
        &[&with(r#""durationMs":800,"duration_ms":800,"ttftMs":125"#)],
    );
    assert_eq!(h.finish().breakdown.rows()[0].timed, 0);
}

#[test]
fn first_token_timing_is_scoped_to_the_meter_and_separate_from_generation() {
    let item = native(2, 100);
    let timed = item.replace(
        "\"status\":",
        r#""timeToFirstTokenMs":125,"generationDurationMs":1200,"status":"#,
    );
    let mut h = History::new(APP);
    add_native(&mut h, "room", &[&timed, &timed]);
    let rows = h.finish().breakdown.rows();
    assert_eq!(rows[0].first_ms.as_deref(), Some("125"));
    assert_eq!(rows[0].first_count, 1);
    let mut h = History::new(APP);
    add_native(&mut h, "room", &[&timed, &timed.replace("125,", "126,")]);
    let rows = h.finish().breakdown.rows();
    assert_eq!(rows[0].first_ms, None);
    assert_eq!(rows[0].generation_ms.as_deref(), Some("1200"));
    let parent =
        google("r", 34).replace("\"payload\":", r#""time_to_first_token_ms":999,"payload":"#);
    assert_eq!(read(&[&parent]).breakdown.rows()[0].first_count, 0);
}

#[test]
fn generic_response_uses_only_same_envelope_generation_and_rejects_hidden_conflicts() {
    let row = google("r", 34);
    let parent = row.replace("\"payload\":", "\"generationDurationMs\":999,\"payload\":");
    assert_eq!(read(&[&parent]).breakdown.rows()[0].timed, 0);
    let response = row.replace(
        "\"responseId\":",
        "\"generationDurationMs\":700,\"responseId\":",
    );
    let later = response.replace("02-11", "02-13");
    let buckets = read(&[&response, &later]).breakdown.rows();
    assert_eq!(buckets[0].date, None);
    assert_eq!(buckets[0].timed, 1);
    assert_eq!(buckets[0].generation_ms.as_deref(), Some("700"));
    assert_eq!(buckets[0].timed_output.as_deref(), Some("12"));
    let claim = r#"{"generationDurationMs":"bad","client":"antigravity_ide"}"#;
    assert!(read(&[&response, claim]).breakdown.rows().is_empty());
    assert!(
        read(&[&response, &google("r", 30)])
            .breakdown
            .rows()
            .is_empty()
    );
}

fn add_native(history: &mut History, conversation: &str, lines: &[&str]) {
    let mut file = history.stage_for(conversation);
    for line in lines {
        file.push(line.as_bytes());
    }
    history.commit(file);
}

#[test]
fn native_planner_steps_reset_per_conversation_and_never_imply_a_total() {
    let row = native(3, 5);
    let mut h = History::new(APP);
    add_native(&mut h, "private-a", &[&row, &row, &native(4, 0)]);
    add_native(
        &mut h,
        "private-a",
        &[&row
            .replace("PLANNER_RESPONSE", "planner_response")
            .replace("MODEL", "model")
            .replace("DONE", "done")],
    );
    add_native(&mut h, "private-b", &[&row]);
    let report = h.finish();
    assert_eq!(
        (
            report.native_keys,
            report.eligible_keys,
            report.repeated_rows
        ),
        (3, 3, 2)
    );
    assert_eq!(
        report.fields.each_ref().map(|m| m.sum),
        [Some(21), Some(249), Some(10), None, None]
    );
    assert_eq!(report.days["2026-02-12"].n, 3);
    assert_eq!(
        (report.with_usage, report.with_response, report.with_model),
        (5, 0, 5)
    );
    assert!(!serde_json::to_string(&report).unwrap().contains("private"));
}

#[test]
fn native_replay_checks_timestamp_model_context_and_each_bucket() {
    let row = native(9, 5);
    for conflict in [
        native(9, 6),
        row.replace("private-model", "other-model"),
        row.replace(".001Z", ".002Z"),
        row.replace("83", "82"),
        row.replace("\"input_tokens\":7", "\"input_tokens\":6"),
        row.replace("\"input_tokens\":7", "\"input_tokens\":-1"),
        row.replace("\"input_tokens\":7", "\"input_tokens\":null"),
        row.replace("\"status\":", "\"sessionId\":\"other\",\"status\":"),
        row.replace(
            "\"status\":",
            "\"parentConversationId\":\"parent\",\"status\":",
        ),
    ] {
        let mut h = History::new(APP);
        add_native(&mut h, "primary", &[&row, &native(10, 4)]);
        add_native(&mut h, "primary", &[&conflict]);
        let r = h.finish();
        assert_eq!(
            (r.eligible_keys, r.excluded_keys, r.fields[2].sum),
            (1, 1, Some(4)),
            "{conflict}"
        );
    }
}

#[test]
fn native_requires_completed_step_with_known_directory_and_never_mixes_generic_accounting() {
    let missing = r#"{"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","step_index":1}"#;
    assert_eq!(read(&[missing]).with_usage, 0);
    let row = native(0, 0);
    assert_eq!(read(&[&row]).missing_key, 1);
    let mut h = History::new(APP);
    add_native(
        &mut h,
        "conv",
        &[
            &row.replace("MODEL", "USER"),
            &row.replace("DONE", "RUNNING"),
            &row.replace("PLANNER_RESPONSE", "TOOL_CALL"),
            &row.replace("\"step_index\":0", "\"step_index\":-1"),
        ],
    );
    assert_eq!(h.finish().eligible_keys, 0);
    for first in [true, false] {
        let mut h = History::new(APP);
        let generic = google("r", 34);
        if first {
            add(&mut h, &[&generic]);
        }
        add_native(&mut h, "conv", &[&row]);
        if !first {
            add(&mut h, &[&generic]);
        }
        let report = h.finish();
        assert_eq!(
            (report.native_keys, report.held_rows, report.fields[2].sum),
            (1, 1, Some(0))
        );
        assert!(report.fields[4].sum.is_none());
    }
}
