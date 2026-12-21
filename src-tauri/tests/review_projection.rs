use agent_usage_monitor::{
    codex::{PayloadEvidence, PayloadField},
    ledger::Ledger,
    preview::review,
    sync::Source,
};

const CODEX: &[u8] = include_bytes!("fixtures/b2/rollout-synthetic.jsonl");

fn response() -> PayloadEvidence {
    PayloadEvidence {
        thread: "thread-b2".into(),
        turn: Some("turn".into()),
        response: "response-a".into(),
        field: PayloadField::Usage,
        input_is_total: true,
        timestamp_is_completion: false,
    }
}

#[test]
fn reviews_have_no_commit_handle_and_unattested_meters_cannot_change_the_projection() {
    let db = Ledger::open(":memory:").unwrap();
    let report = review::compare(&db, &[review::codex(CODEX, &[])]).unwrap();
    assert_eq!(report[&Source::Codex].added.known_tokens, None);
    assert_eq!(report[&Source::Codex].added.records, 0);
    assert_eq!(db.source_revision("codex").unwrap(), 0);
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), None);
}

#[cfg(unix)]
#[test]
fn rollout_review_compares_duplicate_copies_without_publishing_a_cursor() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/b2/rollout-synthetic.jsonl");
    let review = review::file(&path, review::Evidence::Codex(&[response()])).unwrap();
    let replay = review::codex(CODEX, &[response()]);
    let db = Ledger::open(":memory:").unwrap();
    let actual = review::compare(&db, &[review, replay]).unwrap();
    let total = &actual[&Source::Codex];
    assert_eq!(total.added.records, 1);
    assert_eq!(total.added.known_tokens, Some(200));
    assert_eq!(total.added.with_model, 1);
    assert_eq!(total.corrected_after.records, 0);
    assert!(db.get("codex", "response-a").unwrap().is_none());
    assert_eq!(db.source_revision("codex").unwrap(), 0);
}

#[test]
fn packaged_comparison_is_aggregate_only_and_tracks_the_unverified_macos_references() {
    use serde_json::{Value, from_str, to_value};
    let expected: Value = from_str(include_str!("fixtures/b2/preview.json")).unwrap();
    let registry: Value = from_str(include_str!("fixtures/capabilities.json")).unwrap();
    let mut reply = to_value(review::sample().unwrap()).unwrap();
    let review = reply.as_object_mut().unwrap().remove("review").unwrap();
    for source in ["kimi", "codex"] {
        assert_eq!(
            review[source]["coverage"],
            serde_json::json!({
                "snapshots": 1, "acceptedMeters": 2, "distinctKeys": 1,
                "foldedWithin": 1, "repeatedAcross": 0, "unchanged": 0
            })
        );
    }
    assert_eq!(review, expected);
    assert_eq!(
        reply,
        to_value(agent_usage_monitor::preview::sample()).unwrap()
    );
    for source in ["kimi", "codex"] {
        let mut records = registry["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| {
                entry["source"] == source
                    && entry["clientVersion"] == review[source]["version"]
                    && entry["platform"] == "macOS"
            });
        let record = records.next().unwrap();
        assert!(records.next().is_none());
        assert_eq!(record["observation"]["status"], "observed");
        for flag in [
            "historicalUsage",
            "completionTiming",
            "liveSpeed",
            "parentChildAttribution",
        ] {
            assert_eq!(record["release"][flag]["status"], review[source]["release"]);
        }
    }
}

#[test]
fn a_conflict_in_one_copy_cannot_be_bypassed_by_replaying_another_copy() {
    use agent_usage_monitor::sync::Failure;
    let db = Ledger::open(":memory:").unwrap();
    let original = std::str::from_utf8(CODEX).unwrap();
    let other = original
        .lines()
        .nth(2)
        .unwrap()
        .replace("synthetic-c", "other");
    let conflict = format!("{original}{other}\n");
    let valid = || review::codex(CODEX, &[response()]);
    let bad = || review::codex(conflict.as_bytes(), &[response()]);
    for snapshots in [[valid(), bad()], [bad(), valid()]] {
        assert_eq!(review::compare(&db, &snapshots), Err(Failure::Conflict));
    }
    assert!(db.get("codex", "response-a").unwrap().is_none());
}
