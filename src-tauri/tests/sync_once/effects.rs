use super::*;
use agent_usage_monitor::ledger::Effects;

fn paired_input<'a>(run: &'a Run, stream: &'a str) -> SelectedFile<'a> {
    let count_at = row(ROLLOUT, 1).len() as u64;
    let response_at = count_at + row(ROLLOUT, 2).len() as u64;
    SelectedFile::codex(
        codex::Input {
            root: &run.0,
            relative_jsonl: Path::new("pair.jsonl"),
            stream,
        },
        move |offset| {
            Some(if offset == count_at {
                codex::Binding::Count {
                    last: Some(codex::Last::Paired {
                        key: "pair".into(),
                        response: "synthetic-response-c".into(),
                    }),
                    total: None,
                }
            } else if offset == response_at {
                codex::Binding::Response
            } else {
                codex::Binding::Count {
                    last: None,
                    total: Some(codex::Total::Checkpoint {
                        key: "total".into(),
                    }),
                }
            })
        },
    )
}

#[test]
fn codex_receipts_count_booked_keys_and_pending_transitions_not_input_lines() {
    let run = Run::new();
    run.put("pair.jsonl", &[row(ROLLOUT, 1), row(ROLLOUT, 2)].concat());
    let first = sync_once(&run.ledger(), &mut [paired_input(&run, "live")]);
    assert_eq!(first.codex.confirmed_lines(), 2);
    assert_eq!(
        first.codex.effects(),
        Effects {
            pending_added: 1,
            ..Effects::default()
        }
    );
    assert!(run.ledger().pending("codex", "pair").unwrap().is_some());
    run.put("pair.jsonl", ROLLOUT);
    run.put(
        "other.jsonl",
        &codex_pair().replace("synthetic-response-c", "independent"),
    );
    let settled = sync_once(
        &run.ledger(),
        &mut [
            paired_input(&run, "live"),
            run.codex("other.jsonl", "other"),
        ],
    );
    assert_eq!(
        settled.codex.files[0].effects,
        Effects {
            inserted: 1,
            pending_resolved: 1,
            ..Effects::default()
        }
    );
    assert_eq!(
        settled.codex.files[1].effects,
        Effects {
            inserted: 1,
            ..Effects::default()
        }
    );
    assert_eq!(
        settled.codex.effects(),
        Effects {
            inserted: 2,
            pending_resolved: 1,
            ..Effects::default()
        }
    );
    let db = run.ledger();
    assert!(db.pending("codex", "pair").unwrap().is_none());
    assert_eq!(db.baseline("codex", "total").unwrap(), Some(90));
    assert_eq!(db.events_between(i64::MIN, i64::MAX).unwrap().len(), 2);
    drop(db);
    let replay = sync_once(&run.ledger(), &mut [paired_input(&run, "fresh-scan")]);
    assert_eq!(replay.codex.confirmed_lines(), 4);
    assert_eq!(replay.codex.effects(), Effects::default());
}

#[test]
fn claude_reports_corrections_and_durable_link_changes_even_across_files() {
    let run = Run::new();
    let partial = include_str!("../fixtures/claude/partial.jsonl");
    let fragment = row(MESSAGES, 1);
    let prefix = format!("{partial}{fragment}");
    let terminal = row(MESSAGES, 2);
    let updated = fragment.replace("\"output_tokens\":7", "\"output_tokens\":9");
    let update_at = (prefix.len() + terminal.len()) as u64;
    let main_file = |stream| {
        SelectedFile::claude(
            claude::Input {
                root: &run.0,
                relative_jsonl: Path::new("main.jsonl"),
                stream,
            },
            move |at| {
                let (stage, revision, association) = if at == 0 {
                    (claude::Stage::Partial, 2, None)
                } else if at == partial.len() as u64 {
                    (claude::Stage::Partial, 1, Some("group".into()))
                } else if at == update_at {
                    (claude::Stage::Terminal, 2, Some("group".into()))
                } else {
                    (claude::Stage::Terminal, 3, None)
                };
                Some(claude::Evidence::Snapshot {
                    stamp: claude::Stamp { stage, revision },
                    association,
                })
            },
        )
    };
    run.put("main.jsonl", &prefix);
    let pass = sync_once(&run.ledger(), &mut [main_file("main")]);
    assert_eq!(
        pass.claude.effects(),
        Effects {
            inserted: 1,
            pending_added: 1,
            ..Effects::default()
        }
    );
    assert_eq!(run.ledger().claude_pending_count().unwrap(), 1);
    run.put(
        "main.jsonl",
        &format!("{prefix}{terminal}{updated}{}", row(MESSAGES, 4)),
    );
    let pass = sync_once(&run.ledger(), &mut [main_file("main")]);
    assert_eq!(
        pass.claude.effects(),
        Effects {
            inserted: 1,
            corrected: 1,
            pending_updated: 1,
            ..Effects::default()
        }
    );
    assert_eq!(
        run.ledger()
            .get("claude", "msg_fixture_merge")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(7)
    );
    assert_eq!(
        sync_once(&run.ledger(), &mut [main_file("replay")])
            .claude
            .effects(),
        Effects::default()
    );
    fs::remove_file(run.0.join("main.jsonl")).unwrap();
    run.put(
        "proof.jsonl",
        row(include_str!("../fixtures/claude/late-evidence.jsonl"), 1),
    );
    let mut proof = [SelectedFile::claude(
        claude::Input {
            root: &run.0,
            relative_jsonl: Path::new("proof.jsonl"),
            stream: "proof",
        },
        |_| {
            Some(claude::Evidence::Proof {
                association: "group".into(),
            })
        },
    )];
    assert_eq!(
        sync_once(&run.ledger(), &mut proof).claude.effects(),
        Effects {
            inserted: 1,
            pending_resolved: 1,
            ..Effects::default()
        }
    );
    assert_eq!(run.ledger().claude_pending_count().unwrap(), 0);
    assert_eq!(
        run.ledger()
            .get("claude", "msg_fixture_independent")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(9)
    );
}

#[test]
fn a_fragment_and_its_proof_in_one_commit_do_not_report_transient_pending_or_corrections() {
    let run = Run::new();
    let fragment = row(MESSAGES, 1);
    let proof = row(include_str!("../fixtures/claude/late-evidence.jsonl"), 1);
    run.put("mixed.jsonl", &[fragment, fragment, proof, proof].concat());
    let mut files = [SelectedFile::claude(
        claude::Input {
            root: &run.0,
            relative_jsonl: Path::new("mixed.jsonl"),
            stream: "mix",
        },
        |at| {
            Some(if at < (2 * fragment.len()) as u64 {
                claude::Evidence::Snapshot {
                    stamp: claude::Stamp {
                        stage: claude::Stage::Terminal,
                        revision: 1,
                    },
                    association: Some("s".into()),
                }
            } else {
                claude::Evidence::Proof {
                    association: "s".into(),
                }
            })
        },
    )];
    let report = sync_once(&run.ledger(), &mut files);
    assert_eq!(report.claude.confirmed_lines(), 4);
    assert_eq!(
        report.claude.effects(),
        Effects {
            inserted: 1,
            ..Effects::default()
        }
    );
    assert_eq!(run.ledger().claude_pending_count().unwrap(), 0);
    assert_eq!(
        run.ledger()
            .get("claude", "msg_fixture_independent")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(7)
    );
}

#[test]
fn writes_staged_before_a_late_ledger_conflict_do_not_escape_in_the_receipt() {
    use agent_usage_monitor::ledger::{Batch, Candidate};
    let run = Run::new();
    let old = Candidate {
        key: "z-existing".into(),
        revision: 9,
        ..Candidate::default()
    };
    run.ledger()
        .commit(Batch {
            source: "codex",
            stream: "old",
            from: 0,
            through: 1,
            events: &[old],
            states: &[],
        })
        .unwrap();
    let response = row(ROLLOUT, 3);
    run.put(
        "fail.jsonl",
        &format!(
            "{}{}{}",
            row(ROLLOUT, 1),
            response.replace("synthetic-response-c", "a-new"),
            response.replace("synthetic-response-c", "z-existing")
        ),
    );
    let pass = sync_once(&run.ledger(), &mut [run.codex("fail.jsonl", "attempt")]);
    assert_eq!(
        pass.codex.files[0].outcome,
        Outcome::Failed(Failure::BatchRejected)
    );
    assert_eq!(pass.codex.effects(), Effects::default());
    assert_eq!(pass.codex.confirmed_bytes(), 0);
    let db = run.ledger();
    assert!(db.get("codex", "a-new").unwrap().is_none());
    assert_eq!(db.cursor("codex", "attempt").unwrap(), 0);
    assert_eq!(db.get("codex", "z-existing").unwrap().unwrap().revision, 9);
}

#[test]
fn a_late_codex_baseline_updates_an_existing_dependency_before_the_proof_releases_it() {
    use codex::{Binding, Continuity, Last, Total};
    const CHILD: &str = include_str!("../fixtures/codex/sessions/2000/01/02/rollout-child.jsonl");
    const PARENT: &str = include_str!("../fixtures/codex/sessions/2000/01/02/rollout-parent.jsonl");
    let run = Run::new();
    run.put("child.jsonl", CHILD);
    let select = |child| {
        let text = if child { CHILD } else { PARENT };
        SelectedFile::codex(
            codex::Input {
                root: &run.0,
                relative_jsonl: Path::new(if child { "child.jsonl" } else { "parent.jsonl" }),
                stream: if child { "child" } else { "parent" },
            },
            move |at| {
                let second = at == row(text, 1).len() as u64;
                Some(match (child, second) {
                    (true, true) => Binding::Boundary {
                        key: "child-proof".into(),
                    },
                    (true, false) => Binding::Count {
                        last: None,
                        total: Some(Total::Interval {
                            key: "head".into(),
                            baseline: "base".into(),
                            continuity: Continuity::Boundaries {
                                parent: "parent-proof".into(),
                                child: "child-proof".into(),
                            },
                            covered_responses: Some(vec![]),
                        }),
                    },
                    (false, true) => Binding::Count {
                        last: Some(Last::Independent {
                            key: "parent-output".into(),
                        }),
                        total: Some(Total::Checkpoint { key: "base".into() }),
                    },
                    (false, false) => Binding::Boundary {
                        key: "parent-proof".into(),
                    },
                })
            },
        )
    };
    let first = sync_once(&run.ledger(), &mut [select(true)]);
    assert_eq!(
        first.codex.effects(),
        Effects {
            pending_added: 1,
            ..Effects::default()
        }
    );
    run.put("parent.jsonl", &[row(PARENT, 1), row(PARENT, 2)].concat());
    let reclassified = sync_once(&run.ledger(), &mut [select(false)]);
    assert_eq!(
        reclassified.codex.effects(),
        Effects {
            inserted: 1,
            pending_updated: 1,
            ..Effects::default()
        }
    );
    assert_eq!(
        run.ledger()
            .pending("codex", "head")
            .unwrap()
            .unwrap()
            .dependency_key,
        "parent-proof"
    );
    fs::remove_file(run.0.join("child.jsonl")).unwrap();
    run.put("parent.jsonl", PARENT);
    let done = sync_once(&run.ledger(), &mut [select(false)]);
    assert_eq!(
        done.codex.effects(),
        Effects {
            inserted: 1,
            pending_resolved: 1,
            ..Effects::default()
        }
    );
    assert_eq!(
        run.ledger()
            .get("codex", "head")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(20)
    );
}
