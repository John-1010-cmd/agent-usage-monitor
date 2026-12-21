use super::*;
use agent_usage_monitor::{
    preview::{ScanProgress, files, plan_import},
    sync::Source,
};
use std::{ops::ControlFlow, sync::atomic::AtomicBool};

fn proceed(_: usize, _: ScanProgress) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

// More than 1 MiB and 1024 lines. The only billable responses straddle
// multiple batches of non-meter records.
fn large() -> String {
    let padding = format!(
        "{{\"type\":\"other\",\"discard\":\"{}\"}}\n",
        "a".repeat(1024)
    );
    format!(
        "{}{}{}",
        codex_pair(),
        padding.repeat(1024),
        row(ROLLOUT, 3).replace("response-c", "response-d")
    )
}

#[test]
fn larger_plan_deduplicates_across_files_and_keeps_appends_for_next_time() {
    let run = Run::new();
    let db = run.ledger();
    let raw = large();
    let names: Vec<_> = (0..10).map(|i| format!("rollout-{i}.jsonl")).collect();
    for name in &names {
        run.put(name, &codex_pair());
    }
    run.put(&names[0], &raw);
    let select = || names.iter().map(|name| run.codex(name, name)).collect();
    assert_eq!(files(&db, select()).err(), Some(Failure::PreviewLimit));
    assert_eq!(
        files(&db, vec![run.codex(&names[0], "single")]).err(),
        Some(Failure::PreviewLimit)
    );
    let mut progress = vec![];
    let plan = plan_import(&db, select(), |index, p| {
        progress.push((index, p));
        ControlFlow::Continue(())
    })
    .unwrap();
    assert_eq!(progress[0].1.complete_lines, 256);
    let first = progress
        .iter()
        .filter(|p| p.0 == 0)
        .map(|p| p.1)
        .collect::<Vec<_>>();
    assert!(first.len() >= 5 && first.windows(2).all(|w| w[0].through < w[1].through));
    assert_eq!(first.last().unwrap().remaining_bytes(), 0);
    assert_eq!(progress.last().unwrap().0, 9);
    assert_eq!(plan.changes().len(), 2);
    assert_eq!(
        plan.totals(Source::Codex).unwrap().added.known_tokens,
        Some(180)
    );
    assert!(db.get("codex", "synthetic-response-c").unwrap().is_none());
    let extra = row(ROLLOUT, 3).replace("response-c", "response-e");
    run.put(&names[0], &format!("{raw}{extra}"));
    let reports = plan.confirm_cancellable(&AtomicBool::new(false)).unwrap();
    assert_eq!(reports[0].1.outcome, Outcome::Appended);
    assert_eq!(db.cursor("codex", &names[0]).unwrap(), raw.len() as u64);
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), None);
    drop(db);
    let reopened = run.ledger();
    let next = plan_import(&reopened, select(), proceed).unwrap();
    assert_eq!(next.changes().len(), 1);
    assert_eq!(
        next.totals(Source::Codex).unwrap().added.known_tokens,
        Some(90)
    );
    next.confirm().unwrap();
    assert!(
        plan_import(&reopened, select(), proceed)
            .unwrap()
            .changes()
            .is_empty()
    );
}

#[test]
fn large_plan_cancellation_or_an_earlier_prefix_rewrite_discards_the_whole_selection() {
    let run = Run::new();
    let db = run.ledger();
    let raw = large();
    let name = "rollout-big.jsonl";
    run.put(name, &raw);
    run.put("wire.jsonl", row(WIRE, 2));
    let select = || vec![run.codex(name, "big"), run.kimi("wire.jsonl", "wire")];
    assert_eq!(
        plan_import(&db, select(), |_, p| {
            if p.complete_lines >= 512 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .err(),
        Some(Failure::Cancelled)
    );
    let plan = plan_import(&db, select(), proceed).unwrap();
    assert_eq!(
        plan.confirm_cancellable(&AtomicBool::new(true)),
        Err(Failure::Cancelled)
    );
    let rewritten = raw.replacen("response-c", "response-z", 1);
    assert_eq!(
        plan_import(&db, select(), |index, p| {
            if index == 0 && p.complete_lines == 256 {
                run.put(name, &rewritten);
            }
            ControlFlow::Continue(())
        })
        .err(),
        Some(Failure::FileChanged)
    );
    run.put(name, &raw);
    let plan = plan_import(&db, select(), proceed).unwrap();
    run.put(name, &rewritten);
    assert_eq!(plan.confirm(), Err(Failure::FileChanged));
    for (source, stream) in [("kimi", "wire"), ("codex", "big")] {
        assert_eq!(db.cursor(source, stream).unwrap(), 0);
        assert_eq!(db.source_revision(source).unwrap(), 0);
    }
}

#[test]
fn batch_limits_apply_across_files_and_do_not_publish_partial_results() {
    let run = Run::new();
    let db = run.ledger();
    let name = "rollout-one.jsonl";
    let other = "rollout-two.jsonl";
    let select = || vec![run.codex(name, "one"), run.codex(other, "two")];
    run.put(name, &codex_pair());
    run.put(other, &codex_pair());
    fs::OpenOptions::new()
        .write(true)
        .open(run.0.join(other))
        .unwrap()
        .set_len(64 * 1024 * 1024)
        .unwrap();
    assert_eq!(
        plan_import(&db, select(), proceed).err(),
        Some(Failure::PreviewLimit)
    );
    let filler = "{\"type\":\"other\"}\n";
    run.put(
        other,
        &format!("{}{}", codex_pair(), filler.repeat(32_768 - 3)),
    );
    assert_eq!(
        plan_import(&db, select(), proceed).err(),
        Some(Failure::PreviewLimit)
    );
    let many = (0..65).map(|_| run.codex(name, "one")).collect();
    assert_eq!(
        plan_import(&db, many, proceed).err(),
        Some(Failure::PreviewLimit)
    );
    let aliases = vec![run.codex(name, "one"), run.codex(name, "two")];
    assert_eq!(
        plan_import(&db, aliases, proceed).err(),
        Some(Failure::DuplicateStream)
    );
    assert_eq!(db.source_revision("codex").unwrap(), 0);
    assert_eq!(db.cursor("codex", "one").unwrap(), 0);
    assert_eq!(db.cursor("codex", "two").unwrap(), 0);
}

#[test]
fn repeated_coverage_proofs_share_one_budget_across_sources_and_can_retry_separately() {
    let run = Run::new();
    let db = run.ledger();
    let wire = "wire.jsonl";
    let rollout = "rollout-cover.jsonl";
    fn ids() -> Vec<String> {
        (0..1024).map(|i| format!("key-{i}")).collect()
    }
    let kimi_input = || {
        SelectedFile::kimi(
            kimi::WireInput {
                sessions_root: &run.0,
                relative_wire: Path::new(wire),
                stream: "turns",
            },
            |_, kind| {
                assert_eq!(kind, kimi::Kind::TurnEnd);
                Some(kimi::Binding::Complete {
                    turn: kimi::Identity {
                        key: "turn".into(),
                        session: "synthetic".into(),
                        agent: None,
                        parent_agent: None,
                    },
                    steps: ids(),
                })
            },
        )
    };
    let codex_input = || {
        SelectedFile::codex(
            codex::Input {
                root: &run.0,
                relative_jsonl: Path::new(rollout),
                stream: "counts",
            },
            |_| {
                Some(codex::Binding::Count {
                    last: None,
                    total: Some(codex::Total::Interval {
                        key: "interval".into(),
                        baseline: "base".into(),
                        continuity: codex::Continuity::SameThread,
                        covered_responses: Some(ids()),
                    }),
                })
            },
        )
    };
    let select = || vec![kimi_input(), codex_input()];
    let write_rollout = |n| {
        run.put(
            rollout,
            &format!("{}{}", row(ROLLOUT, 1), row(ROLLOUT, 4).repeat(n)),
        )
    };
    run.put(wire, &row(WIRE, 4).repeat(16));
    write_rollout(16);
    let exact = plan_import(&db, select(), proceed).unwrap();
    assert!(exact.changes().is_empty());
    drop(exact);
    write_rollout(17);
    assert_eq!(
        plan_import(&db, select(), proceed).err(),
        Some(Failure::PreviewLimit)
    );
    assert_eq!(db.cursor("kimi", "turns").unwrap(), 0);
    assert_eq!(db.cursor("codex", "counts").unwrap(), 0);
    for input in select() {
        let plan = plan_import(&db, vec![input], proceed).unwrap();
        assert!(plan.changes().is_empty());
        plan.confirm().unwrap();
    }
    assert_eq!(
        db.cursor("kimi", "turns").unwrap(),
        (row(WIRE, 4).len() * 16) as u64
    );
    assert_eq!(
        db.cursor("codex", "counts").unwrap(),
        (row(ROLLOUT, 1).len() + row(ROLLOUT, 4).len() * 17) as u64
    );
    let retry = plan_import(&db, select(), proceed).unwrap();
    assert!(retry.reports().all(|(_, r)| r.confirmed_lines == 0));
}
