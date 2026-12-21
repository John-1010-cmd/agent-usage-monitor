use agent_usage_monitor::usage_breakdown::{Breakdown, model_label};
use chrono::NaiveDate;
use serde_json::json;

#[test]
fn labels_emit_only_controlled_model_names() {
    for (alias, short) in [
        ("provider/GPT-5.3-Codex", "gpt-5.3-codex"),
        ("gemini-4-neon-xhigh", "gemini-4-neon-xhigh"),
        ("MODEL_GEMINI_4_CARBON_HIGH", "gemini-4-carbon-high"),
        ("codex-auto-review", "codex-auto-review"),
        ("gpt-6.3-tenant", "gpt-6.3-family"),
        ("gpt-6.3-astra", "gpt-6.3-astra"),
        ("gpt-6.2-sol", "gpt-6.2-sol"),
        ("Kimi-K2.5", "kimi-k2.5"),
        ("MODEL_GEMINI_3_PRO_HIGH", "gemini-3-pro-high"),
        ("models/gemini-3.1-pro-low", "gemini-3.1-pro-low"),
        ("Gemini-3-pro-XHigh", "gemini-3-pro-xhigh"),
        ("gpt-5.3-private", "gpt-5.3-family"),
        ("gpt-8.1-tenant", "gpt-family"),
        ("codex-private-alias", "codex-family"),
        ("claude-sonnet-4-6-thinking", "claude-sonnet-4-6-thinking"),
    ] {
        assert_eq!(model_label(alias).as_deref(), Some(short));
        assert_eq!(model_label(short).as_deref(), Some(short));
    }
    for unsafe_name in [
        "",
        "unknown",
        "gpt-5-",
        "gpt-5-tenant-name",
        "gpt-5.123456789",
        "gpt-5@id",
        "gpt-5.3-reasoning-tenant",
        "gpt-5/../gpt-5",
        "../gpt-5",
        "/gpt-5",
        "oauth:private/gpt-5",
        "gpt-5\n",
        "gpt-5.3-codex\u{202e}",
        "gemini-3-pro-tenant",
        "gemini-4-neon-tenant",
        "gemini-4-neon-",
        "claude-tenant-4-5",
        "kimi-k2-company",
        "private/tenant/gemini-3-pro",
        "gpt-5.3-private123",
        "codex-private-name-tenant",
        "gpt-5.3-abcdefghijklmnopqrstu",
    ] {
        assert_eq!(model_label(unsafe_name), None);
    }
}

#[test]
fn paired_generation_sums_do_not_include_untimed_output_or_zero_samples() {
    let mut totals = Breakdown::default();
    let day = NaiveDate::from_ymd_opt(2026, 2, 12);
    for (output, ms) in [
        (Some(8), Some(100)),
        (Some(11), Some(900)),
        (Some(79), Some(99)),
        (Some(100), None),
        (None, Some(200)),
        (Some(0), Some(400)),
    ] {
        totals.add(
            day,
            Some("custom/GPT-5"),
            [Some(1), Some(0), output, None, None],
            ms,
        );
    }
    let buckets = totals.rows();
    assert_eq!(
        serde_json::to_value(buckets).unwrap(),
        json!([{
            "date":"2026-02-12","model":"gpt-5","records":6,
            "fields":[{"n":6,"sum":"6"},{"n":6,"sum":"0"},{"n":5,"sum":"198"},{"n":0,"sum":null},{"n":0,"sum":null}],
            "timed":2,"timedOutput":"19","generationMs":"1000","firstCount":0,"firstMs":null,"peakTenths":"800","skippedTiming":0,
            "parts":[{"hour":null,"long":false,"records":1,"values":["1","0",null,null,null]},
                     {"hour":null,"long":false,"records":5,"values":["5","0","198",null,null]}]
        }])
    );
}

#[test]
fn unknown_date_and_model_are_preserved_without_leaking_private_aliases() {
    let mut totals = Breakdown::default();
    let day = NaiveDate::from_ymd_opt(2026, 2, 12);
    for (date, model) in [
        (day, Some("gpt-5")),
        (None, Some("gpt-5")),
        (day, Some("private-model")),
        (day, None),
        (day, Some("gemini-3-pro")),
    ] {
        totals.add(date, model, [None, None, Some(u64::MAX), None, None], None);
    }
    let buckets = totals.rows();
    assert_eq!(buckets.len(), 4);
    assert_eq!(buckets[0].date, None);
    assert_eq!(buckets[1].model, None);
    assert_eq!(buckets[1].records, 2);
    assert_eq!(
        buckets[1].fields[2].sum.as_deref(),
        Some("36893488147419103230")
    );
    assert!(
        buckets
            .iter()
            .all(|b| b.timed == 0 && b.generation_ms.is_none() && b.timed_output.is_none())
    );
    assert!(!serde_json::to_string(&buckets).unwrap().contains("private"));
}

#[test]
fn events_are_capped_but_aggregates_cover_every_record() {
    let day = NaiveDate::from_ymd_opt(2025, 1, 1);
    let mut data = Breakdown::default();
    for i in (0..4100).rev() {
        data.add_at(
            day,
            Some("local/gemini-4-neon-xhigh"),
            [Some(1), Some(2), Some(30), None, None],
            Some(500),
            Some(1_735_689_600_000 + i),
            Some(125),
        );
    }
    let (rows, events) = data.into_parts();
    assert_eq!(events.len(), 4096);
    assert_eq!(events[0].at_ms, 1_735_689_604_099);
    assert_eq!(events[4095].at_ms, 1_735_689_600_004);
    assert_eq!(events[0].model.as_deref(), Some("gemini-4-neon-xhigh"));
    assert_eq!(rows[0].records, 4100);
    assert_eq!(rows[0].peak_tenths.as_deref(), Some("600"));
    assert_eq!(rows[0].first_count, 4100);
    assert_eq!(rows[0].first_ms.as_deref(), Some("512500"));
}

#[test]
fn kimi_bursts_do_not_define_speed_or_remove_tokens() {
    use agent_usage_monitor::{sync::Source, usage_snapshot::analyze};
    let bytes = br#"{"type":"context.append_loop_event","agentId":"main","time":1735747200000,"event":{"type":"step.end","messageId":"m","turnId":"t","uuid":"u","model":"gpt-6.3-astra","llmFirstTokenLatencyMs":13000,"llmStreamDurationMs":106,"usage":{"output":424}}}
"#;
    let r = analyze(Source::Kimi, &[bytes]).unwrap();
    let (rows, events) = r.breakdown.into_parts();
    assert_eq!(rows[0].fields[2].sum.as_deref(), Some("424"));
    assert_eq!(rows[0].peak_tenths, None);
    assert_eq!(rows[0].timed, 0);
    assert_eq!(events[0].generation_ms, None);
    assert_eq!(events[0].first_ms.as_deref(), Some("13000"));
}
