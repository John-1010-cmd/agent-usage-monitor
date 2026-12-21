use super::*;
use agent_usage_monitor::{
    codex::{PayloadEvidence, PayloadField},
    kimi::nested::{Profile, Step, TimeUnit},
    preview::review::{Evidence, compare, file},
    sync::Source,
};

const K: &str = include_str!("../fixtures/b2/wire.jsonl");
const C: &str = include_str!("../fixtures/b2/rollout-synthetic.jsonl");
const BASELINE: &str = include_str!("../fixtures/b2/rollout-baseline.jsonl");
const PROFILE: Profile<'_> = Profile {
    session: "sample-b2",
    time: TimeUnit::UnixMilliseconds,
    input_other_is_new: true,
    stream_is_generation: false,
};

#[test]
fn explicit_kimi_session_must_not_be_reassigned_by_a_foreign_profile() {
    use agent_usage_monitor::preview::{self, Gap};
    let run = Run::new();
    let db = run.ledger();
    let path = run.0.join("wire.jsonl");
    let select = || {
        SelectedFile::kimi_nested(
            kimi::WireInput {
                sessions_root: &run.0,
                relative_wire: Path::new("wire.jsonl"),
                stream: "wire",
            },
            PROFILE,
            |_| Some(kimi::nested::Evidence::IndependentWithModel(step())),
        )
    };
    for session in ["foreign", "", PROFILE.session] {
        let text = row(K, 3).replacen('{', &format!(r#"{{"sessionId":"{session}","#), 1);
        run.put("wire.jsonl", &text);
        let snapshot = file(
            &path,
            Evidence::Kimi(
                PROFILE,
                &[kimi::nested::Evidence::IndependentWithModel(step())],
            ),
        )
        .unwrap();
        let report = compare(&db, std::slice::from_ref(&snapshot)).unwrap();
        if session == PROFILE.session {
            let preview = preview::files(&db, vec![select()]).unwrap();
            assert_eq!(preview.totals(Source::Kimi), Some(&report[&Source::Kimi]));
            preview.confirm().unwrap();
            assert_eq!(
                db.get("kimi", &step().key(session))
                    .unwrap()
                    .unwrap()
                    .tokens
                    .output,
                Some(60)
            );
        } else {
            assert_eq!(report[&Source::Kimi].added.records, 0);
            assert_eq!(snapshot.summary.uncovered[&Gap::InvalidRecord], 1);
            assert!(matches!(
                preview::files(&db, vec![select()]),
                Err(Failure::RecordRejected { offset: 0 })
            ));
            assert_eq!(db.cursor("kimi", "wire").unwrap(), 0);
        }
    }
}
fn step() -> Step {
    Step {
        agent: "worker".into(),
        turn_id: "turn".into(),
        message_id: "msg".into(),
        uuid: "step-a".into(),
    }
}
fn proof() -> PayloadEvidence {
    PayloadEvidence {
        thread: "thread-b2".into(),
        response: "response-a".into(),
        turn: Some("turn".into()),
        field: PayloadField::Usage,
        input_is_total: true,
        timestamp_is_completion: false,
    }
}

fn selected_response<'a>(run: &'a Run, name: &'a str) -> SelectedFile<'a> {
    SelectedFile::codex(
        codex::Input {
            root: &run.0,
            relative_jsonl: Path::new(name),
            stream: name,
        },
        |_| Some(codex::Binding::Payload(proof())),
    )
}

#[test]
fn ambiguous_codex_meters_fail_both_review_and_confirmation() {
    use agent_usage_monitor::preview::{Gap, files};
    let run = Run::new();
    let db = run.ledger();
    let name = "rollout-ambiguous.jsonl";
    let header = row(C, 1);
    let meter = row(C, 3);
    for extra in [
        meter.replacen('{', r#"{"usage":{"output_tokens":999},"#, 1),
        meter.replacen('{', r#"{"token_usage":{"output_tokens":999},"#, 1),
        row(C, 4).replace("token_count", "other"),
        String::from(
            "{\"type\":\"other\",\"response\":{\"id\":\"misplaced\",\"status\":\"completed\",\"usage\":{\"output_tokens\":9}}}\n",
        ),
    ] {
        run.put(name, &format!("{header}{extra}"));
        let snapshot = file(&run.0.join(name), Evidence::Codex(&[proof()])).unwrap();
        assert_eq!(snapshot.summary.uncovered[&Gap::InvalidRecord], 1);
        assert_eq!(
            compare(&db, &[snapshot]).unwrap()[&Source::Codex]
                .added
                .records,
            0
        );
        assert_eq!(
            files(&db, vec![selected_response(&run, name)]).err(),
            Some(Failure::RecordRejected {
                offset: header.len() as u64
            })
        );
        assert_eq!(db.cursor("codex", name).unwrap(), 0);
        assert_eq!(db.source_revision("codex").unwrap(), 0);
        assert!(db.get("codex", "response-a").unwrap().is_none());
    }
}

#[test]
fn codex_forks_constrain_the_review_without_counting_as_meters() {
    use agent_usage_monitor::preview::{files, review::audit};
    let run = Run::new();
    let db = run.ledger();
    let [a, b] = ["rollout-active.jsonl", "rollout-archive.jsonl"];
    let with_parent = |parent: &str| {
        row(C, 1).replace(r#""id":"#, &format!(r#""forked_from_id":"{parent}","id":"#))
    };
    let read = |name| file(&run.0.join(name), Evidence::Codex(&[proof()])).unwrap();
    let select = || vec![selected_response(&run, a), selected_response(&run, b)];
    let active = format!("{}{}", with_parent("parent-a"), row(C, 3));
    run.put(a, &active);
    run.put(b, &active);
    let result = audit(&db, &[read(a), read(b)]).unwrap();
    let report = &result[&Source::Codex];
    assert_eq!(
        (
            report.distinct_keys,
            report.repeated_across,
            report.accepted_meters
        ),
        (1, 1, 2)
    );
    assert_eq!(
        files(&db, select()).unwrap().totals(Source::Codex),
        Some(&report.changes)
    );
    let other = with_parent("parent-b");
    // Codex fact conflicts reject the batch. Failure::Conflict is reserved
    // here for a stale preview, checkpoint or revision.
    let rejected = Failure::BatchRejected;
    run.put(b, &format!("{active}{other}"));
    assert_eq!(audit(&db, &[read(b)]), Err(rejected));
    assert_eq!(
        files(&db, vec![selected_response(&run, b)]).err(),
        Some(rejected)
    );
    run.put(b, &format!("{other}{}", row(C, 3)));
    assert_eq!(audit(&db, &[read(a), read(b)]), Err(rejected));
    assert_eq!(audit(&db, &[read(b), read(a)]), Err(rejected));
    assert_eq!(files(&db, select()).err(), Some(rejected));
    assert_eq!(db.source_revision("codex").unwrap(), 0);
    files(&db, vec![selected_response(&run, a)])
        .unwrap()
        .confirm()
        .unwrap();
    assert_eq!(audit(&db, &[read(b)]), Err(rejected));
    assert_eq!(
        files(&db, vec![selected_response(&run, b)]).err(),
        Some(rejected)
    );
    assert_eq!(db.cursor("codex", b).unwrap(), 0);
}

#[test]
fn full_b2_audit_keeps_unbound_meters_visible_but_cannot_authorize_import() {
    use agent_usage_monitor::preview::{Pending, files, review::audit};

    let run = Run::new();
    let db = run.ledger();
    let wire = "wire.jsonl";
    let rollout = "rollout-synthetic.jsonl";
    run.put(wire, K);
    run.put(rollout, C);
    let steps = [kimi::nested::Evidence::IndependentWithModel(step())];
    let responses = [proof()];
    let start = |text: &str, n| (1..n).map(|i| row(text, i).len() as u64).sum::<u64>();
    let terminals = [start(K, 3), start(K, 4)];
    let receipts = [start(C, 3), start(C, 6)];
    for attested in [true, false] {
        let reviews = [
            file(
                &run.0.join(wire),
                Evidence::Kimi(PROFILE, if attested { &steps } else { &[] }),
            )
            .unwrap(),
            file(
                &run.0.join(rollout),
                Evidence::Codex(if attested { &responses } else { &[] }),
            )
            .unwrap(),
        ];
        let totals = audit(&db, &reviews).unwrap();
        for (snapshot, source, pending, tokens) in [
            (&reviews[0], Source::Kimi, Pending::UnpairedModel, 160),
            (&reviews[1], Source::Codex, Pending::UnpairedCount, 200),
        ] {
            assert!(snapshot.summary.uncovered.is_empty());
            assert_eq!(snapshot.summary.pending[&pending], 1);
            assert_eq!(
                snapshot
                    .summary
                    .pending
                    .get(&Pending::MissingEvidence)
                    .copied(),
                (!attested).then_some(2)
            );
            let report = &totals[&source];
            assert_eq!(
                (
                    report.accepted_meters,
                    report.folded_within,
                    report.distinct_keys
                ),
                if attested { (2, 1, 1) } else { (0, 0, 0) }
            );
            assert_eq!(
                report.changes.added.known_tokens,
                attested.then_some(tokens)
            );
            assert_eq!(report.changes.source_pending, 0);
        }

        // Only the fixture's two terminal lines and two payloads have independent evidence.
        // The model hint and token_count must not inherit it from a nearby line.
        let k = SelectedFile::kimi_nested(
            kimi::WireInput {
                sessions_root: &run.0,
                relative_wire: Path::new(wire),
                stream: "k",
            },
            PROFILE,
            |at| {
                (attested && terminals.contains(&at))
                    .then(|| kimi::nested::Evidence::IndependentWithModel(step()))
            },
        );
        let c = SelectedFile::codex(
            codex::Input {
                root: &run.0,
                relative_jsonl: Path::new(rollout),
                stream: "c",
            },
            |at| (attested && receipts.contains(&at)).then(|| codex::Binding::Payload(proof())),
        );
        for (input, offset) in [
            (k, start(K, 2)),
            (c, start(C, if attested { 4 } else { 3 })),
        ] {
            assert_eq!(
                files(&db, vec![input]).err(),
                Some(Failure::RecordRejected { offset })
            );
        }
        for (source, stream, kind) in [("kimi", "k", Source::Kimi), ("codex", "c", Source::Codex)] {
            assert_eq!(db.cursor(source, stream).unwrap(), 0);
            assert_eq!(db.source_revision(source).unwrap(), 0);
            assert_eq!(db.last_sync_success_ms(kind).unwrap(), None);
        }
        assert!(
            db.get("kimi", &step().key(PROFILE.session))
                .unwrap()
                .is_none()
        );
        assert!(db.get("codex", "response-a").unwrap().is_none());
    }
}

#[test]
fn reviewed_meter_coverage_separates_copies_from_unchanged_ledger_rows() {
    use agent_usage_monitor::preview::{files, review::audit};
    let run = Run::new();
    let db = run.ledger();
    let rows = [row(C, 1), row(C, 3), row(C, 6)].concat();
    let names = ["rollout-current.jsonl", "rollout-archive.jsonl"];
    let reviews = names.map(|name| {
        run.put(name, &rows);
        file(&run.0.join(name), Evidence::Codex(&[proof()])).unwrap()
    });
    let selection = || {
        names
            .iter()
            .map(|name| selected_response(&run, name))
            .collect()
    };
    let before = audit(&db, &reviews).unwrap();
    let summary = &before[&Source::Codex];
    assert_eq!(
        (
            summary.snapshots,
            summary.accepted_meters,
            summary.distinct_keys
        ),
        (2, 4, 1)
    );
    assert_eq!(
        (
            summary.folded_within,
            summary.repeated_across,
            summary.unchanged
        ),
        (2, 1, 0)
    );
    let plan = files(&db, selection()).unwrap();
    assert_eq!(plan.totals(Source::Codex), Some(&summary.changes));
    assert_eq!(plan.changes().len(), 1);
    assert_eq!(summary.changes.added.known_tokens, Some(200));
    plan.confirm().unwrap();
    drop(db);
    let db = run.ledger();
    let after = audit(&db, &reviews).unwrap();
    let summary = &after[&Source::Codex];
    assert_eq!(
        (
            summary.unchanged,
            summary.distinct_keys,
            summary.repeated_across
        ),
        (1, 1, 1)
    );
    assert_eq!(summary.changes, Default::default());
    assert_eq!(
        db.get("codex", "response-a")
            .unwrap()
            .unwrap()
            .tokens
            .known_total()
            .unwrap(),
        (200, true)
    );
    assert!(files(&db, selection()).unwrap().changes().is_empty());
}

#[test]
fn the_same_two_files_and_archives_match_the_packaged_diff_on_a_readonly_ledger() {
    let run = Run::new();
    run.put("rollout-base.jsonl", BASELINE);
    let original = run.ledger();
    let input = codex::Input {
        root: &run.0,
        relative_jsonl: Path::new("rollout-base.jsonl"),
        stream: "base",
    };
    codex::replay_file(&original, input, |_| Some(codex::Binding::Payload(proof()))).unwrap();
    drop(original);
    let path = run.0.join("usage.sqlite3");
    let before = fs::read(&path).unwrap();
    let ledger = Ledger::open_dashboard_readonly(&path).unwrap().unwrap();
    let mut snapshots = vec![];
    for folder in ["active", "archived"] {
        let wire = format!("{folder}/wire.jsonl");
        let rollout = format!("{folder}/rollout-synthetic.jsonl");
        run.put(&wire, K);
        run.put(&rollout, C);
        snapshots.push(
            file(
                &run.0.join(wire),
                Evidence::Kimi(
                    PROFILE,
                    &[kimi::nested::Evidence::IndependentWithModel(step())],
                ),
            )
            .unwrap(),
        );
        snapshots.push(file(&run.0.join(rollout), Evidence::Codex(&[proof()])).unwrap());
    }
    let report = compare(&ledger, &snapshots).unwrap();
    snapshots.reverse();
    assert_eq!(compare(&ledger, &snapshots).unwrap(), report);
    let k = &report[&Source::Kimi];
    assert_eq!(
        (k.added.records, k.added.known_tokens, k.added.incomplete),
        (1, Some(160), 1)
    );
    let c = &report[&Source::Codex];
    assert_eq!(
        (
            c.added.records,
            c.corrected_after.records,
            c.removed.records
        ),
        (0, 1, 0)
    );
    assert_eq!(c.corrected_before.known_tokens, Some(90));
    assert_eq!(c.corrected_before.with_model, 0);
    assert_eq!(c.corrected_after.known_tokens, Some(200));
    assert_eq!(c.corrected_after.with_model, 1);
    assert_eq!(
        ledger.cursor("codex", "base").unwrap(),
        BASELINE.len() as u64
    );
    assert_eq!(ledger.last_sync_success_ms(Source::Codex).unwrap(), None);
    assert!(
        ledger
            .get("kimi", &step().key(PROFILE.session))
            .unwrap()
            .is_none()
    );
    drop(ledger);
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn conflict_on_one_kimi_snapshot_blocks_that_identity_across_copies_only() {
    let run = Run::new();
    let read = |wire: &str| {
        run.put("wire.jsonl", wire);
        file(
            &run.0.join("wire.jsonl"),
            Evidence::Kimi(
                PROFILE,
                &[kimi::nested::Evidence::IndependentWithModel(step())],
            ),
        )
        .unwrap()
    };
    let valid = || read(K);
    let bad = || read(&K.replacen("synthetic-k", "synthetic-other", 1));
    let db = run.ledger();
    for snapshots in [[valid(), bad()], [bad(), valid()]] {
        assert_eq!(compare(&db, &snapshots), Err(Failure::Conflict));
    }
    run.put("rollout-synthetic.jsonl", C);
    let codex = file(
        &run.0.join("rollout-synthetic.jsonl"),
        Evidence::Codex(&[proof()]),
    )
    .unwrap();
    let total = compare(&db, &[bad(), codex]).unwrap();
    assert_eq!(total[&Source::Kimi].added.records, 0);
    assert_eq!(total[&Source::Codex].added.known_tokens, Some(200));
    assert_eq!(db.source_revision("kimi").unwrap(), 0);
}

#[test]
fn bounded_reviews_refuse_link_aliases_wrong_names_relative_paths_and_overflow() {
    let run = Run::new();
    let read = |path: &Path| file(path, Evidence::Codex(&[proof()]));
    let path = run.0.join("rollout-review.jsonl");
    run.put("rollout-review.jsonl", C);
    assert!(matches!(
        read(Path::new("rollout-review.jsonl")),
        Err(Failure::InvalidSelection)
    ));
    assert!(matches!(
        read(&run.0.join("wrong.jsonl")),
        Err(Failure::InvalidSelection)
    ));
    assert!(matches!(
        read(&run.0.join("other/../rollout-review.jsonl")),
        Err(Failure::InvalidSelection)
    ));
    let link = run.0.join("rollout-link.jsonl");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(matches!(read(&link), Err(Failure::InvalidSelection)));
    fs::hard_link(&path, run.0.join("rollout-hard.jsonl")).unwrap();
    assert!(matches!(read(&path), Err(Failure::InvalidSelection)));
    run.put("rollout-large.jsonl", &" ".repeat(1024 * 1024 + 1));
    assert!(matches!(
        read(&run.0.join("rollout-large.jsonl")),
        Err(Failure::PreviewLimit)
    ));
}
