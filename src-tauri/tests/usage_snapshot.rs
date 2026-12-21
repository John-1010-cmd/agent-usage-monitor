use agent_usage_monitor::{
    sync::Source,
    usage_snapshot::{Error, History, analyze, codex_history_primary, codex_primary},
};
use serde_json::json;

fn step(session: &str, output: u64, ms: u64) -> String {
    let row = json!({"type":"context.append_loop_event","agentId":"main","sessionId":session,"time":ms,
        "event":{"type":"step.end","turnId":"turn","messageId":"message","uuid":"step",
                 "usage":{"inputOther":10,"inputCacheRead":0,"output":output}}});
    format!("{row}\n")
}

fn header(id: &str) -> String {
    format!(
        "{}\n",
        json!({"type":"session_meta","payload":{"id":id,"source":"vscode"}})
    )
}

fn usage(stamp: &str) -> String {
    let row = json!({"type":"response_item","timestamp":stamp,"payload":{
        "type":"synthetic_meter","response_id":"response-private","model":"model-private","turn_id":"turn-private",
        "usage":{"input_tokens":20,"cached_input_tokens":15,"output_tokens":6,"reasoning_output_tokens":1,"total_tokens":26}}});
    format!("{row}\n")
}

#[test]
fn caps_isolate_entire_files_including_late_conflicting_data() {
    assert_eq!(analyze(Source::Kimi, &[]).unwrap_err(), Error::FileCount);
    assert_eq!(
        analyze(Source::Kimi, &[b"{}\n".as_slice(); 33]).unwrap_err(),
        Error::FileCount
    );
    assert_eq!(
        analyze(Source::Claude, &[b"{}\n"]).unwrap_err(),
        Error::Unsupported
    );
    let good = step("room", 0, 1_735_747_200_000);
    let too_many = step("room", 100, 1_735_747_200_000) + &"{}\n".repeat(512);
    let too_wide = step("room", 200, 1_735_747_200_000) + &"x".repeat(256 * 1024 + 1);
    let too_large = vec![b'x'; 2 * 1024 * 1024 + 1];
    let r = analyze(
        Source::Kimi,
        &[
            good.as_bytes(),
            too_many.as_bytes(),
            too_wide.as_bytes(),
            &too_large,
            b"",
        ],
    )
    .unwrap();
    assert_eq!(
        (r.files, r.rejected_files, r.held_contexts, r.lines),
        (1, 4, 0, 1)
    );
    assert_eq!(r.fields[2].sum, Some(0));
    assert_eq!(r.fields[4].sum, None);
    assert_eq!(r.days["2025-01-02"].sum, Some(0));
    let r = analyze(Source::Kimi, &[good.as_bytes(); 32]).unwrap();
    assert_eq!((r.files, r.repeated_rows, r.eligible_keys), (32, 31, 1));
}

#[test]
fn exclude_forks_subagents_and_mixed_contexts_even_when_late() {
    let primary = header("main");
    assert!(codex_primary(primary.as_bytes()));
    assert!(codex_primary(primary.trim().as_bytes()));
    assert!(!codex_primary((primary.clone() + &primary).as_bytes()));
    let meter = usage("2025-01-01T15:59:59.999Z");
    let valid = primary.clone() + &meter;
    for fields in [
        json!({"id":"main","source":{"subagent":{"thread_spawn":{}}}}),
        json!({"id":"main","source":"vscode","agent_nickname":"private"}),
        json!({"id":"main","source":"cli","agent_role":"worker"}),
        json!({"id":"main","source":"cli","forked_from_id":"parent"}),
        json!({"id":"main","source":"unknown"}),
        json!({"id":"","source":"cli"}),
        json!({"id":"main"}),
    ] {
        let bad = format!("{}\n", json!({"type":"session_meta","payload":fields}));
        assert!(!codex_primary(bad.as_bytes()));
        let conflict = meter.replace("model-private", "bad") + &bad;
        let result = analyze(Source::Codex, &[conflict.as_bytes(), valid.as_bytes()]).unwrap();
        assert_eq!(
            (result.files, result.rejected_files, result.held_contexts),
            (1, 1, 1)
        );
        assert_eq!(result.fields[4].sum, Some(26));
    }
    let conflict = valid.replace("\"usage\":", "\"thread_id\":\"different\",\"usage\":");
    let r = analyze(Source::Codex, &[conflict.as_bytes(), valid.as_bytes()]).unwrap();
    assert_eq!(
        (r.eligible_keys, r.held_contexts, r.repeated_rows),
        (1, 1, 0)
    );
}

#[test]
fn kimi_parent_and_agent_switch_cannot_affect_good_file() {
    let good = step("room", 6, 1_735_747_199_999);
    let parent = step("room", 7, 1_735_747_200_000)
        + r#"{"type":"anything","parentAgentId":"parent"}"#
        + "\n";
    let mixed = good.clone() + &good.replace("main", "child");
    let report = analyze(
        Source::Kimi,
        &[parent.as_bytes(), good.as_bytes(), mixed.as_bytes()],
    )
    .unwrap();
    assert_eq!(
        (report.files, report.rejected_files, report.held_contexts),
        (1, 2, 2)
    );
    assert_eq!(report.days["2025-01-01"].sum, Some(6));
    assert_eq!(report.fields[2].sum, Some(6));
}

#[test]
fn mirrored_context_and_date_disagreements_are_order_independent() {
    let a = header("thread") + &usage("2025-01-01T16:00:00Z");
    let after = header("thread") + &usage("2025-01-02T00:00:00+08:00");
    let r = analyze(Source::Codex, &[a.as_bytes(), after.as_bytes()]).unwrap();
    assert_eq!(r.days["2025-01-02"].sum, Some(6));
    assert_eq!(r.repeated_rows, 1);
    let next = header("thread") + &usage("2025-01-02T16:00:00Z");
    let r = analyze(Source::Codex, &[a.as_bytes(), next.as_bytes()]).unwrap();
    assert!(r.days.is_empty());
    assert_eq!(r.fields[2].sum, Some(6));
    for b in [
        a.replace("thread", "another"),
        a.replace("turn-private", "turn-other"),
        a.replace("model-private", "different")
            .replace("\"usage\"", "\"token_usage\""),
    ] {
        let one = analyze(Source::Codex, &[a.as_bytes(), b.as_bytes()]).unwrap();
        let two = analyze(Source::Codex, &[b.as_bytes(), a.as_bytes()]).unwrap();
        assert_eq!(one, two);
        assert_eq!((one.excluded_keys, one.eligible_keys), (1, 0));
        assert!(one.days.is_empty());
    }
}

#[test]
fn invalid_dates_and_private_fields_do_not_enter_the_trend_or_output() {
    let unknown = header("thread-private") + &usage("not-a-date");
    let r = analyze(Source::Codex, &[unknown.as_bytes()]).unwrap();
    assert_eq!(r.fields[2].sum, Some(6));
    assert!(r.days.is_empty());
    assert!(!serde_json::to_string(&r).unwrap().contains("private"));
    let r = analyze(Source::Kimi, &[step("room", 4, 1_735_747_200).as_bytes()]).unwrap();
    assert_eq!(r.fields[2].sum, Some(4));
    assert!(r.days.is_empty());
}

#[test]
fn replay_with_bad_meter_excludes_only_the_matching_key() {
    let kimi = step("room", 5, 1_735_689_600_000);
    let other = kimi.replace("\"uuid\":\"step\"", "\"uuid\":\"other\"");
    for bad in ["-1", "\"5\"", "[]", "true", "5,\"output\":5"] {
        let broken = kimi.replace("\"output\":5", &format!("\"output\":{bad}"));
        let a = analyze(
            Source::Kimi,
            &[kimi.as_bytes(), broken.as_bytes(), other.as_bytes()],
        )
        .unwrap();
        let b = analyze(
            Source::Kimi,
            &[other.as_bytes(), broken.as_bytes(), kimi.as_bytes()],
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(
            (a.invalid, a.excluded_keys, a.eligible_keys, a.repeated_rows),
            (1, 1, 1, 1)
        );
        assert_eq!(a.fields[2].sum, Some(5));
    }
    let good = header("thread") + &usage("2025-01-01T00:00:01Z");
    for field in ["usage", "token_usage"] {
        for bad in [
            "[]",
            "null",
            "false",
            r#"{"input_tokens":-1}"#,
            r#"{"total_tokens":26,"total_tokens":26}"#,
        ] {
            let broken = format!(
                r#"{{"type":"response_item","payload":{{"response_id":"response-private","{field}":{bad}}}}}"#
            ) + "\n";
            let r = analyze(Source::Codex, &[good.as_bytes(), broken.as_bytes()]).unwrap();
            assert_eq!((r.eligible_keys, r.excluded_keys), (0, 1));
            assert_eq!(r.secondary_overlap, u32::from(field == "token_usage"));
            assert!(r.days.is_empty());
            assert!(r.fields.iter().all(|c| c.sum.is_none()));
        }
    }
}

#[test]
fn explicit_parent_markers_and_wrong_session_are_not_primary() {
    let main = header("thread");
    for name in [
        "parent_agent_id",
        "parentSessionId",
        "subagent",
        "agentRole",
        "agent_nickname",
    ] {
        for row in [
            main.replacen('{', &format!(r#"{{"{name}":"private","#), 1),
            main.replace("\"id\":", &format!(r#""{name}":"private","id":"#)),
        ] {
            assert!(!codex_primary(row.as_bytes()));
        }
        let bad = main.clone()
            + &usage("2025-01-03T00:00:00Z")
                .replace("\"usage\":", &format!(r#""{name}":"private","usage":"#))
                .replace("\"output_tokens\":6", "\"output_tokens\":-1");
        let r = analyze(Source::Codex, &[bad.as_bytes()]).unwrap();
        assert_eq!((r.held_contexts, r.primary_rows), (1, 0));
    }
    let wrong = main.replace("\"id\":", "\"thread_id\":\"other\",\"id\":");
    assert!(!codex_primary(wrong.as_bytes()));

    let kimi = step("room", 6, 1_735_747_200_000);
    for marker in [
        r#""parentSessionId":"parent""#,
        r#""parent_agent_id":"parent""#,
        r#""agentId":"child""#,
        r#""sessionId":"other""#,
    ] {
        let nested = kimi.replace("\"usage\":", &format!("{marker},\"usage\":"));
        let r = analyze(Source::Kimi, &[nested.as_bytes(), kimi.as_bytes()]).unwrap();
        assert_eq!(
            (r.files, r.held_contexts, r.eligible_keys, r.repeated_rows),
            (1, 1, 1, 0)
        );
    }
}

#[test]
fn unrelated_kimi_notifications_and_missing_labels_do_not_erase_steps() {
    let events = r#"{"type":"context.append_loop_event","agentId":"helper","event":{"type":"tool.start","parentAgentId":"main"}}
{"type":"usage.record","sessionId":"hint","agentId":"helper","usage":{"output":40}}
{"type":"context.append_loop_event","agentId":"","event":{"type":"step.end","usage":{"output":100}}}
"#;
    let one = step("room", 12, 1_735_747_200_000);
    let another = one.replace("\"sessionId\":\"room\"", "\"sessionId\":\"\"");
    let data = events.to_owned() + &one + &another;
    let r = analyze(Source::Kimi, &[data.as_bytes()]).unwrap();
    assert_eq!(
        (
            r.files,
            r.eligible_keys,
            r.missing_key,
            r.repeated_rows,
            r.other_meter_rows
        ),
        (1, 1, 1, 1, 1)
    );
    assert_eq!(r.fields[2].sum, Some(12));
}

#[test]
fn spawn_notices_bind_the_parent_without_importing_child_usage() {
    let meter = step("room", 6, 1_735_747_199_999);
    let no_usage =
        r#"{"type":"context.append_loop_event","agentId":"main","event":{"type":"step.end"}}"#;
    let both = format!("{meter}{no_usage}\n");
    let r = analyze(Source::Kimi, &[both.as_bytes()]).unwrap();
    assert_eq!((r.primary_rows, r.with_usage, r.missing_key), (2, 1, 1));
    let notice = json!({"type":"subagent.spawned","parentAgentId":"main","subagentId":"child"});
    for data in [format!("{notice}\n{meter}"), format!("{meter}{notice}\n")] {
        let report = analyze(Source::Kimi, &[data.as_bytes()]).unwrap();
        assert_eq!(
            (report.files, report.primary_rows, report.fields[2].sum),
            (1, 1, Some(6))
        );
    }
    for (field, value) in [
        ("parentAgentId", json!("other")),
        ("subagentId", json!("main")),
        ("usage", json!({"output":99})),
        ("event", json!({"type":"step.end"})),
        ("parentSessionId", json!("other")),
        ("agentId", json!("child")),
        ("type", json!("usage.record")),
    ] {
        let mut wrong = notice.clone();
        wrong[field] = value;
        let data = format!("{meter}{wrong}\n");
        let r = analyze(Source::Kimi, &[data.as_bytes()]).unwrap();
        assert_eq!((r.held_contexts, r.eligible_keys), (1, 0), "{field}");
    }
}

#[test]
fn streaming_history_exceeds_all_sampling_limits_and_drops_uncommitted_files() {
    let base = step("main", 3, 1_735_747_200_000);
    let mut history = History::new(Source::Kimi).unwrap();
    let mut aborted = history.stage();
    aborted.push(
        base.replace("\"output\":3", "\"output\":999")
            .trim_end()
            .as_bytes(),
    );
    drop(aborted);
    let mut stage = history.stage();
    let large = base.replacen(
        '{',
        &format!("{{\"ignored\":\"{}\",", "x".repeat(2_200_000)),
        1,
    );
    stage.push(large.trim_end().as_bytes());
    stage.invalid();
    stage.push(b"malformed");
    for _ in 0..2048 {
        stage.push(base.trim_end().as_bytes());
    }
    history.commit(stage);
    for n in 0..40 {
        let mut another = history.stage();
        another.push(
            base.replace("\"step\"", &format!("\"step{n}\""))
                .trim_end()
                .as_bytes(),
        );
        history.commit(another);
    }
    let report = history.finish();
    assert_eq!((report.files, report.invalid, report.lines), (41, 2, 2091));
    assert_eq!((report.eligible_keys, report.repeated_rows), (41, 2048));
    assert_eq!(report.fields[2].sum, Some(123));
    assert_eq!(report.days["2025-01-02"].n, 41);
    assert!(History::new(Source::Claude).is_err());
}

#[test]
fn streaming_codex_ignores_non_meter_child_notices_and_rejects_ambiguous_owners() {
    let header = header("primary").replace(
        "\"source\":",
        &format!("\"instructions\":\"{}\",\"source\":", "z".repeat(300_000)),
    );
    assert!(!codex_primary(header.as_bytes()));
    assert!(codex_history_primary(header.as_bytes()));
    let meter = usage("2025-01-01T00:00:00Z");
    let mut history = History::new(Source::Codex).unwrap();
    let mut main = history.stage();
    main.push(header.trim_end().as_bytes());
    main.push(br#"{"type":"event_msg","payload":{"type":"agent_spawn","parent_thread_id":"main","thread_id":"child"}}"#);
    main.push(br#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"output_tokens":999}}}}"#);
    main.push(meter.trim_end().as_bytes());
    assert!(!main.held());
    history.commit(main);
    let mut child = history.stage();
    child.push(header.trim_end().as_bytes());
    child.push(
        meter
            .replace("response-private", "other")
            .trim_end()
            .as_bytes(),
    );
    child.push(
        meter
            .replace("\"usage\":", "\"parent_thread_id\":\"owner\",\"usage\":")
            .trim_end()
            .as_bytes(),
    );
    assert!(child.held());
    history.commit(child);
    let report = history.finish();
    assert_eq!(
        (report.files, report.held_contexts, report.rejected_files),
        (1, 1, 1)
    );
    assert_eq!((report.primary_rows, report.counter_rows), (1, 1));
    assert_eq!(report.fields[2].sum, Some(6));
}

#[test]
fn streaming_merges_primary_and_secondary_across_files_before_projecting_days() {
    let data = usage("2025-01-02T00:00:00Z");
    let a = header("owner") + &data + &data;
    let b = header("owner")
        + &data.replace("01-02", "01-03")
        + &data.replace("\"usage\"", "\"token_usage\"");
    let c = header("owner")
        + &data
            .replace("\"usage\"", "\"token_usage\"")
            .replace("model-private", "other");
    let run = |files: &[&str]| {
        let mut history = History::new(Source::Codex).unwrap();
        for text in files {
            let mut stage = history.stage();
            for line in text.lines() {
                stage.push(line.as_bytes());
            }
            history.commit(stage);
        }
        history.finish()
    };
    let r = run(&[&a, &b]);
    assert_eq!(r, run(&[&b, &a]));
    assert_eq!(
        (r.eligible_keys, r.repeated_rows, r.secondary_overlap),
        (1, 2, 1)
    );
    assert_eq!(r.fields[2].sum, Some(6));
    assert!(r.days.is_empty());
    let excluded = run(&[&a, &b, &c]);
    assert_eq!(excluded, run(&[&c, &b, &a]));
    assert_eq!((excluded.eligible_keys, excluded.excluded_keys), (0, 1));
    assert!(excluded.fields.iter().all(|field| field.sum.is_none()));
    assert!(excluded.days.is_empty());
}

#[test]
fn streaming_rejects_missing_headers_wrong_sources_and_late_header_changes() {
    let main = header("main");
    let meter = usage("2025-01-01T00:00:00Z");
    let mut history = History::new(Source::Codex).unwrap();
    let mut missing = history.stage();
    missing.push(meter.trim_end().as_bytes());
    assert!(missing.held());
    history.commit(missing);
    let mut unreadable = history.stage();
    unreadable.invalid();
    unreadable.push(main.trim_end().as_bytes());
    history.commit(unreadable);
    let mut late = history.stage();
    late.push(main.trim_end().as_bytes());
    late.push(meter.trim_end().as_bytes());
    late.push(br#"{"type":"session_meta","payload":false}"#);
    history.commit(late);
    let mut foreign = History::new(Source::Kimi).unwrap().stage();
    foreign.push(step("main", 99, 1_735_747_200_000).trim_end().as_bytes());
    history.commit(foreign);
    let mut clean = history.stage();
    clean.push(main.trim_end().as_bytes());
    clean.invalid();
    clean.push(meter.trim_end().as_bytes());
    history.commit(clean);
    let r = history.finish();
    assert_eq!((r.held_contexts, r.rejected_files, r.files), (4, 4, 1));
    assert_eq!((r.lines, r.invalid, r.repeated_rows), (3, 1, 0));
    assert_eq!(r.fields[2].sum, Some(6));
}

#[test]
fn codex_nested_subcounts_must_agree_and_are_never_added_to_totals() {
    let flat = usage("2025-01-01T00:00:00Z");
    let nested = flat
        .replace(
            r#""cached_input_tokens":15"#,
            r#""input_tokens_details":{"cached_tokens":15}"#,
        )
        .replace(
            r#""reasoning_output_tokens":1"#,
            r#""output_tokens_details":{"reasoning_tokens":1}"#,
        );
    let report = analyze(Source::Codex, &[nested.as_bytes(), flat.as_bytes()]).unwrap();
    assert_eq!(
        report.fields.map(|f| f.sum),
        [Some(20), Some(15), Some(6), Some(1), Some(26)]
    );
    for conflict in [
        r#""cached_input_tokens":14"#,
        r#""reasoning_output_tokens":2"#,
    ] {
        let bad = nested.replace(
            r#""input_tokens":20"#,
            &format!(r#""input_tokens":20,{conflict}"#),
        );
        let r = analyze(Source::Codex, &[flat.as_bytes(), bad.as_bytes()]).unwrap();
        assert_eq!((r.excluded_keys, r.eligible_keys), (1, 0));
        assert!(r.fields.iter().all(|f| f.sum.is_none()));
    }
}
