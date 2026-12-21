use super::*;
use agent_usage_monitor::{preview::files, sync::Source};

#[test]
fn one_physical_input_cannot_supply_two_confirmable_streams() {
    let run = Run::new();
    let db = run.ledger();
    let line = row(WIRE, 2);
    run.put("wire.jsonl", line);
    let alias = || {
        SelectedFile::kimi(
            kimi::WireInput {
                sessions_root: &run.0,
                relative_wire: Path::new("./wire.jsonl"),
                stream: "second",
            },
            |_, _| {
                Some(kimi::Binding::Independent(kimi::Identity {
                    key: "other-kimi".into(),
                    session: "synthetic".into(),
                    agent: None,
                    parent_agent: None,
                }))
            },
        )
    };
    let result = files(&db, vec![run.kimi("wire.jsonl", "first"), alias()]);
    assert_eq!(
        result.map(|p| p.changes().len()),
        Err(Failure::DuplicateStream)
    );
    let scan = agent_usage_monitor::preview::scan_files(
        &db,
        vec![run.kimi("wire.jsonl", "first"), alias()],
        |_, _| std::ops::ControlFlow::Continue(()),
    );
    assert_eq!(
        scan.map(|s| s.kimi.added.records),
        Err(Failure::DuplicateStream)
    );
    assert_eq!(db.cursor("kimi", "first").unwrap(), 0);
    assert_eq!(db.cursor("kimi", "second").unwrap(), 0);

    // Equal bytes in a physical archive copy remain eligible for logical-key deduplication.
    run.put("copy/wire.jsonl", line);
    let plan = files(
        &db,
        vec![
            run.kimi("wire.jsonl", "first"),
            run.kimi("copy/wire.jsonl", "second"),
        ],
    )
    .unwrap();
    assert_eq!(plan.changes().len(), 1);
    plan.confirm().unwrap();
    for stream in ["first", "second"] {
        assert_eq!(db.cursor("kimi", stream).unwrap(), line.len() as u64);
    }
}

#[test]
fn preview_estimate_coverage_counts_free_rows_but_not_unpriced_rows() {
    use agent_usage_monitor::catalog::{Catalog, CatalogEntry, Layer, Rule};
    let run = Run::new();
    let db = run.ledger();
    run.put("wire.jsonl", row(WIRE, 2));
    let select = || vec![run.kimi("wire.jsonl", "k")];
    let preview = files(&db, select()).unwrap();
    let coverage = |p: &agent_usage_monitor::preview::FilesPreview<'_>| {
        let t = &p.totals(Source::Kimi).unwrap().added;
        serde_json::to_value(t).unwrap()["estimated"].clone()
    };
    assert_eq!(coverage(&preview), 0);
    db.activate_catalog(&Catalog {
        version: "synthetic-free".into(),
        entries: vec![CatalogEntry {
            layer: Layer::Manual,
            source: "kimi".into(),
            model: "fixture-model".into(),
            rule: Rule::Rates(["0", "0", "0", "0"].map(String::from)),
        }],
        ..Catalog::default()
    })
    .unwrap();
    assert_eq!(preview.confirm().unwrap_err(), Failure::Conflict);
    let refreshed = files(&db, select()).unwrap();
    assert_eq!(coverage(&refreshed), 1);
    assert!(db.get("kimi", "one-kimi").unwrap().is_none());
    refreshed.confirm().unwrap();
    assert!(
        run.ledger()
            .get("kimi", "one-kimi")
            .unwrap()
            .unwrap()
            .charge
            .is_some()
    );
}

#[test]
fn expired_confirmation_requires_a_new_preview_and_never_advances_either_stream() {
    use std::time::Duration;
    let run = Run::new();
    let db = run.ledger();
    run.put("wire.jsonl", row(WIRE, 2));
    run.put("second.jsonl", &codex_pair());
    let select = || vec![run.kimi("wire.jsonl", "k"), run.codex("second.jsonl", "c")];
    let old = files(&db, select()).unwrap();
    assert_eq!(old.changes().len(), 2);
    assert_eq!(
        old.confirm_within(Duration::ZERO).unwrap_err(),
        Failure::PreviewExpired
    );
    for (source, stream) in [("kimi", "k"), ("codex", "c")] {
        assert_eq!(db.cursor(source, stream).unwrap(), 0);
        assert_eq!(db.source_revision(source).unwrap(), 0);
    }
    let refreshed = files(&db, select()).unwrap();
    assert_eq!(refreshed.changes().len(), 2);
    refreshed.confirm().unwrap();
    assert!(files(&run.ledger(), select()).unwrap().changes().is_empty());
}

#[test]
fn import_previews_one_net_change_per_key_and_commits_only_after_confirmation() {
    let run = Run::new();
    let db = run.ledger();
    run.put("synthetic/wire.jsonl", row(WIRE, 2));
    run.put("active/live.jsonl", &codex_pair());
    run.put("archived/copy.jsonl", &codex_pair());
    let selection = || {
        vec![
            run.kimi("synthetic/wire.jsonl", "live"),
            run.codex("active/live.jsonl", "live"),
            run.codex("archived/copy.jsonl", "archive"),
        ]
    };
    let preview = files(&db, selection()).unwrap();
    assert_eq!(preview.changes().len(), 2);
    assert_eq!(
        preview
            .reports()
            .map(|(_, r)| r.effects.inserted)
            .collect::<Vec<_>>(),
        [1, 1, 0]
    );
    assert!(db.get("kimi", "one-kimi").unwrap().is_none());
    assert_eq!(db.cursor("codex", "live").unwrap(), 0);
    drop(preview);
    assert_eq!(db.source_revision("codex").unwrap(), 0);
    let actual = files(&db, selection()).unwrap().confirm().unwrap();
    assert_eq!(actual.len(), 3);
    assert_eq!(actual[2].1.index, 2);
    drop(db);
    let db = run.ledger();
    assert!(db.get("kimi", "one-kimi").unwrap().is_some());
    assert!(db.get("codex", "synthetic-response-c").unwrap().is_some());
    assert_eq!(
        db.cursor("codex", "archive").unwrap(),
        codex_pair().len() as u64
    );
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), None);
    assert!(files(&db, selection()).unwrap().changes().is_empty());
}

#[test]
fn a_late_rewrite_of_either_input_rolls_back_the_whole_import() {
    let run = Run::new();
    let db = run.ledger();
    for rewrite_kimi in [false, true] {
        run.put("wire.jsonl", row(WIRE, 2));
        run.put("second.jsonl", &codex_pair());
        let plan = files(
            &db,
            vec![run.kimi("wire.jsonl", "k"), run.codex("second.jsonl", "c")],
        )
        .unwrap();
        if rewrite_kimi {
            run.put("wire.jsonl", &row(WIRE, 2).replace("120", "121"));
        } else {
            run.put("second.jsonl", &codex_pair().replace("90", "91"));
        }
        assert_eq!(plan.confirm().unwrap_err(), Failure::FileChanged);
        assert_eq!(db.cursor("kimi", "k").unwrap(), 0);
        assert_eq!(db.cursor("codex", "c").unwrap(), 0);
        assert_eq!(db.source_revision("kimi").unwrap(), 0);
        assert_eq!(db.source_revision("codex").unwrap(), 0);
        assert!(
            run.ledger()
                .events_between(i64::MIN, i64::MAX)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn appends_wait_for_a_new_plan_and_another_commit_invalidates_the_old_plan() {
    let run = Run::new();
    let db = run.ledger();
    run.put("wire.jsonl", row(WIRE, 2));
    run.put("second.jsonl", &codex_pair());
    let selection = || vec![run.kimi("wire.jsonl", "k"), run.codex("second.jsonl", "c")];
    let plan = files(&db, selection()).unwrap();
    run.put(
        "second.jsonl",
        &format!(
            "{}{}",
            codex_pair(),
            row(ROLLOUT, 3).replace("synthetic-response-c", "new-c")
        ),
    );
    let confirmed = plan.confirm().unwrap();
    assert_eq!(confirmed[1].1.outcome, Outcome::Appended);
    assert_eq!(db.cursor("codex", "c").unwrap(), codex_pair().len() as u64);
    assert!(db.get("codex", "new-c").unwrap().is_none());
    let stale = files(&db, selection()).unwrap();
    assert_eq!(
        sync_once(&run.ledger(), &mut [run.kimi("wire.jsonl", "other")])
            .kimi
            .status(),
        Status::ReadThrough
    );
    assert_eq!(stale.confirm().unwrap_err(), Failure::Conflict);
    let fresh = files(&db, selection()).unwrap();
    let totals = fresh.totals(Source::Codex).unwrap();
    assert_eq!(
        (
            totals.added.known_tokens,
            totals.added.records,
            totals.added.incomplete
        ),
        (Some(90), 1, 1)
    );
    assert_eq!(
        (
            totals.corrected_before.records,
            totals.corrected_after.records,
            totals.removed.records
        ),
        (0, 0, 0)
    );
    fresh.confirm().unwrap();
    assert!(db.get("codex", "new-c").unwrap().is_some());
}
