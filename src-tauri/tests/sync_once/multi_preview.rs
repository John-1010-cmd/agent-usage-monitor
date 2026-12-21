use super::*;
use agent_usage_monitor::{ledger::Effects, preview::scan_files, sync::Source};
use std::ops::ControlFlow::Continue;

#[test]
fn reader_lock_wait_counts_towards_confirmation_age() {
    use agent_usage_monitor::preview::files;
    use rusqlite::{Connection, ErrorCode};
    use std::{
        thread,
        time::{Duration, Instant},
    };

    let run = Run::new();
    let ledger = run.ledger();
    run.put("wire.jsonl", row(WIRE, 2));
    let path = run.0.join("usage.sqlite3");
    let reader = Connection::open(&path).unwrap();
    reader
        .execute_batch("PRAGMA journal_mode=DELETE; BEGIN; SELECT * FROM sqlite_schema;")
        .unwrap();
    let probe = Connection::open(&path).unwrap();
    probe.busy_timeout(Duration::ZERO).unwrap();
    let select = || vec![run.kimi("wire.jsonl", "a")];
    let plan = files(&ledger, select()).unwrap();
    let ttl = Duration::from_millis(300);
    let result = thread::scope(|scope| {
        scope.spawn(move || {
            let start = Instant::now();
            loop {
                match probe.execute_batch("SELECT * FROM sqlite_schema;") {
                    Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => break,
                    Err(e) => panic!("unexpected lock probe error: {e}"),
                    Ok(()) => {
                        assert!(start.elapsed() < Duration::from_secs(4));
                        thread::yield_now();
                    }
                }
            }
            thread::sleep(ttl);
            reader.execute_batch("ROLLBACK").unwrap();
        });
        plan.confirm_within(ttl)
    });
    assert_eq!(result.unwrap_err(), Failure::PreviewExpired);
    assert_eq!(ledger.cursor("kimi", "a").unwrap(), 0);
    assert_eq!(ledger.source_revision("kimi").unwrap(), 0);
    files(&ledger, select()).unwrap().confirm().unwrap();
    assert!(files(&run.ledger(), select()).unwrap().changes().is_empty());
}

#[test]
fn archive_replay_is_folded_but_equal_amounts_with_distinct_ids_remain_separate() {
    let run = Run::new();
    let first = codex_pair();
    run.put("live.jsonl", &first);
    run.put("archive.jsonl", &first);
    run.put(
        "other.jsonl",
        &first.replace("synthetic-response-c", "another"),
    );
    run.put("wire.jsonl", row(WIRE, 2));
    let selected = || {
        vec![
            run.codex("live.jsonl", "live"),
            run.kimi("wire.jsonl", "live"),
            run.codex("archive.jsonl", "archive"),
            run.codex("other.jsonl", "other"),
        ]
    };
    let mut observed = Vec::new();
    let report = scan_files(&run.ledger(), selected(), |index, p| {
        observed.push((index, p.complete_lines));
        Continue(())
    })
    .unwrap();
    assert_eq!(observed, [(0, 2), (1, 1), (2, 2), (3, 2)]);
    assert_eq!(report.kimi.files[0].index, 1);
    assert_eq!(report.kimi.added.known_tokens, Some(120));
    assert_eq!(report.codex.files[1].index, 2);
    assert_eq!(report.codex.files[1].effects, Effects::default());
    assert_eq!(report.codex.files[1].progress.unwrap().complete_lines, 2);
    assert_eq!(report.codex.added.records, 2);
    assert_eq!(report.codex.added.known_tokens, Some(180));
    assert_eq!(report.codex.added.incomplete, 2);
    assert_eq!(report.codex.added.with_model, 2);
    assert_eq!(report.codex.effects().inserted, 2);
    let db = run.ledger();
    assert_eq!(db.source_revision("codex").unwrap(), 0);
    assert_eq!(db.last_sync_success_ms(Source::Kimi).unwrap(), None);
    assert!(db.events_between(i64::MIN, i64::MAX).unwrap().is_empty());
    let actual = sync_once(&db, &mut selected());
    assert_eq!(actual.codex.effects(), report.codex.effects());
    assert_eq!(actual.kimi.effects(), report.kimi.effects());
    let old_success = actual.codex.last_success_ms.unwrap();
    drop(db);
    let db = Ledger::open_dashboard_readonly(&run.0.join("usage.sqlite3"))
        .unwrap()
        .unwrap();
    let rescan = scan_files(&db, vec![run.codex("live.jsonl", "fresh")], |_, _| {
        Continue(())
    })
    .unwrap();
    assert_eq!(rescan.codex.added.records, 0);
    assert_eq!(rescan.codex.added.known_tokens, None);
    assert_eq!(db.cursor("codex", "fresh").unwrap(), 0);
    assert_eq!(
        db.last_sync_success_ms(Source::Codex).unwrap(),
        Some(old_success)
    );
}

const CHILD: &str = include_str!("../fixtures/codex/sessions/2000/01/02/rollout-child.jsonl");
const PARENT: &str = include_str!("../fixtures/codex/sessions/2000/01/02/rollout-parent.jsonl");

fn fork<'a>(run: &'a Run, file: &'a str, child: bool) -> SelectedFile<'a> {
    use codex::{Binding, Continuity, Last, Total};
    let text = if child { CHILD } else { PARENT };
    let second = row(text, 1).len() as u64;
    let third = second + row(text, 2).len() as u64;
    SelectedFile::codex(
        codex::Input {
            root: &run.0,
            relative_jsonl: Path::new(file),
            stream: file,
        },
        move |at| match (child, at) {
            (true, n) if n == second => Some(Binding::Boundary {
                key: "child-side".into(),
            }),
            (true, n) if n == third => Some(Binding::Count {
                last: None,
                total: Some(Total::Interval {
                    key: "remainder".into(),
                    baseline: "base".into(),
                    continuity: Continuity::Boundaries {
                        parent: "parent-side".into(),
                        child: "child-side".into(),
                    },
                    covered_responses: Some(vec![]),
                }),
            }),
            (false, n) if n == second => Some(Binding::Count {
                last: Some(Last::Independent {
                    key: "parent-output".into(),
                }),
                total: Some(Total::Checkpoint { key: "base".into() }),
            }),
            (false, n) if n == third => Some(Binding::Boundary {
                key: "parent-side".into(),
            }),
            _ => None,
        },
    )
}

#[test]
fn rejecting_line_257_withdraws_the_entire_parent_including_its_proof() {
    let run = Run::new();
    let prefix = format!("{PARENT}{}", "{\"type\":\"ignored\"}\n".repeat(253));
    run.put("child.jsonl", CHILD);
    run.put("parent.jsonl", &format!("{prefix}{}", row(ROLLOUT, 3)));
    run.put("sibling.jsonl", &codex_pair());
    run.put("wire.jsonl", row(WIRE, 2));
    let mut provisional = Vec::new();
    let result = scan_files(
        &run.ledger(),
        vec![
            fork(&run, "child.jsonl", true),
            fork(&run, "parent.jsonl", false),
            run.codex("sibling.jsonl", "sibling"),
            run.kimi("wire.jsonl", "live"),
        ],
        |i, p| {
            provisional.push((i, p.complete_lines));
            Continue(())
        },
    )
    .unwrap();
    assert_eq!(provisional, [(0, 3), (1, 256), (2, 2), (3, 1)]);
    let failed = &result.codex.files[1];
    assert_eq!(
        failed.outcome,
        Outcome::Failed(Failure::RecordRejected {
            offset: prefix.len() as u64
        })
    );
    assert_eq!(failed.progress, None);
    assert_eq!(failed.effects, Effects::default());
    assert_eq!(
        result.codex.effects(),
        Effects {
            inserted: 1,
            pending_added: 1,
            ..Effects::default()
        }
    );
    assert_eq!(result.codex.pending, Some(1));
    assert_eq!(result.codex.added.known_tokens, Some(90));
    assert_eq!(result.kimi.added.known_tokens, Some(120));
    let db = run.ledger();
    assert_eq!(db.cursor("codex", "parent.jsonl").unwrap(), 0);
    assert!(db.baseline("codex", "base").unwrap().is_none());
    assert!(db.pending("codex", "remainder").unwrap().is_none());
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), None);
}

#[test]
fn selection_failures_are_local_and_duplicate_streams_are_rejected_before_reading() {
    let run = Run::new();
    run.put("private/wire.jsonl", row(WIRE, 2));
    run.put("valid.jsonl", &codex_pair());
    fs::create_dir(run.0.join("directory.jsonl")).unwrap();
    let mut visited = Vec::new();
    let result = scan_files(
        &run.ledger(),
        vec![
            run.kimi("private/wire.jsonl", "shared"),
            run.codex("missing.jsonl", "no-file"),
            run.kimi("missing/wire.jsonl", "shared"),
            run.claude("unknown.jsonl", "shared"),
            run.codex("directory.jsonl", "bad-file"),
            run.codex("valid.jsonl", "shared"),
        ],
        |index, _| {
            visited.push(index);
            Continue(())
        },
    )
    .unwrap();
    assert_eq!(visited, [5]);
    assert_eq!(result.kimi.status(), Status::Failed);
    assert!(result.kimi.needs_review());
    assert_eq!(result.codex.status(), Status::Incomplete);
    assert!(result.codex.needs_review());
    assert_eq!(result.kimi.files.len(), 2);
    for file in &result.kimi.files {
        assert_eq!(file.outcome, Outcome::Failed(Failure::DuplicateStream));
        assert_eq!(file.progress, None);
    }
    assert_eq!(result.kimi.added.known_tokens, None);
    assert_eq!(result.kimi.pending, None);
    assert_eq!(
        result.codex.files[0].outcome,
        Outcome::Failed(Failure::NotFound)
    );
    assert_eq!(
        result.codex.files[1].outcome,
        Outcome::Failed(Failure::InvalidSelection)
    );
    assert_eq!(result.codex.files[2].index, 5);
    assert_eq!(result.codex.added.known_tokens, Some(90));
    assert_eq!(result.codex.pending, Some(0));
    assert_eq!(
        result.claude.files[0].outcome,
        Outcome::Failed(Failure::Unsupported)
    );
    assert_eq!(result.claude.pending, None);
    let diagnostic = format!("{result:?}");
    for private in [
        "private",
        "shared",
        ".jsonl",
        "synthetic-response-c",
        "fixture-model",
    ] {
        assert!(!diagnostic.contains(private));
    }
}

#[test]
fn a_late_parent_settles_only_the_child_delta_and_archive_replays_do_not_repeat_it() {
    for parent_first in [false, true] {
        let run = Run::new();
        run.put("child.jsonl", CHILD);
        run.put("archive.jsonl", CHILD);
        run.put("parent.jsonl", PARENT);
        let db = run.ledger();
        let child = || fork(&run, "child.jsonl", true);
        let early = scan_files(&db, vec![child()], |_, _| Continue(())).unwrap();
        assert_eq!(early.codex.status(), Status::ReadThrough);
        assert_eq!(early.codex.pending, Some(1));
        assert!(early.codex.needs_review());
        assert_eq!(early.codex.added.known_tokens, None);
        assert_eq!(early.kimi.status(), Status::NotSelected);
        assert!(!early.kimi.needs_review());
        let inputs = || {
            let parent = fork(&run, "parent.jsonl", false);
            let archive = fork(&run, "archive.jsonl", true);
            if parent_first {
                vec![parent, child(), archive]
            } else {
                vec![child(), archive, parent]
            }
        };
        let settled = scan_files(&db, inputs(), |_, _| Continue(()))
            .unwrap()
            .codex;
        assert_eq!(settled.status(), Status::ReadThrough);
        assert!(!settled.needs_review());
        assert_eq!(settled.pending, Some(0));
        assert_eq!(settled.added.records, 2);
        assert_eq!(settled.added.known_tokens, Some(120));
        assert_eq!(
            settled.effects().pending_resolved,
            u128::from(!parent_first)
        );
        assert_eq!(db.baseline("codex", "base").unwrap(), None);
        assert_eq!(db.pending("codex", "remainder").unwrap(), None);
        assert_eq!(db.source_revision("codex").unwrap(), 0);
        let actual = sync_once(&db, &mut inputs());
        assert_eq!(settled.effects(), actual.codex.effects());
        drop(db);
        let db = run.ledger();
        assert_eq!(
            db.get("codex", "parent-output")
                .unwrap()
                .unwrap()
                .tokens
                .output,
            Some(100)
        );
        assert_eq!(
            db.get("codex", "remainder").unwrap().unwrap().tokens.output,
            Some(20)
        );
    }
}

#[test]
fn coverage_counts_only_new_complete_lines_and_keeps_gaps_tails_and_appends_distinct() {
    use std::{fs::OpenOptions, io::Write};
    let run = Run::new();
    let header = row(ROLLOUT, 1);
    let response = row(ROLLOUT, 3);
    run.put("live.jsonl", header);
    let seeded = sync_once(&run.ledger(), &mut [run.codex("live.jsonl", "live")]);
    let frozen = format!("{header}{response}");
    run.put("live.jsonl", &frozen);
    run.put("other.jsonl", &format!("{header}bad\n{{\r"));
    let selection = || {
        vec![
            run.codex("live.jsonl", "live"),
            run.codex("missing.jsonl", "missing"),
            run.codex("other.jsonl", "other"),
        ]
    };
    let result = scan_files(&run.ledger(), selection(), |i, _| {
        if i == 2 {
            OpenOptions::new()
                .append(true)
                .open(run.0.join("live.jsonl"))
                .unwrap()
                .write_all(response.replace("synthetic-response-c", "next").as_bytes())
                .unwrap();
        }
        Continue(())
    })
    .unwrap()
    .codex;
    let coverage = result.coverage();
    assert_eq!(coverage.included_files, 2);
    assert_eq!(coverage.excluded_files, 1);
    assert_eq!(coverage.complete_lines, 3);
    assert_eq!(coverage.flagged_lines, 1);
    assert_eq!(
        coverage.complete_bytes,
        (response.len() + header.len() + 4) as u128
    );
    assert_eq!(coverage.tail_bytes, 2);
    assert_eq!(coverage.appended_files, 1);
    assert_eq!(result.files[0].outcome, Outcome::Appended);
    assert_eq!(result.files[0].progress.unwrap().start, header.len() as u64);
    assert_eq!(
        result.files[0].progress.unwrap().horizon,
        frozen.len() as u64
    );
    assert_eq!(result.files[2].outcome, Outcome::AwaitingLine);
    assert_eq!(result.status(), Status::Incomplete);
    assert_eq!(result.added.known_tokens, Some(90));
    let db = run.ledger();
    let next = scan_files(&db, selection(), |_, _| Continue(())).unwrap();
    assert_eq!(next.codex.added.known_tokens, Some(180));
    assert_eq!(db.cursor("codex", "live").unwrap(), header.len() as u64);
    assert_eq!(
        db.last_sync_success_ms(Source::Codex).unwrap(),
        seeded.codex.last_success_ms
    );
}

#[test]
fn changing_the_ledger_invalidates_the_preview_even_if_the_only_file_is_withdrawn() {
    let run = Run::new();
    run.put("wire.jsonl", row(WIRE, 2));
    let prefix = format!("{}{}", codex_pair(), "{\"type\":\"ignored\"}\n".repeat(254));
    run.put("fail.jsonl", &format!("{prefix}{}", row(ROLLOUT, 2)));
    let db = run.ledger();
    let result = scan_files(&db, vec![run.codex("fail.jsonl", "failed")], |_, p| {
        assert_eq!(p.complete_lines, 256);
        let writer = sync_once(&run.ledger(), &mut [run.kimi("wire.jsonl", "other")]);
        assert_eq!(writer.kimi.effects().inserted, 1);
        Continue(())
    });
    assert_eq!(result.unwrap_err(), Failure::Conflict);
    assert_eq!(db.source_revision("codex").unwrap(), 0);
    assert_eq!(
        db.get("kimi", "one-kimi").unwrap().unwrap().tokens.output,
        Some(120)
    );
}

#[test]
fn cancellation_and_changed_earlier_inputs_never_publish_the_remaining_totals() {
    use std::ops::ControlFlow::Break;
    for expected in [Failure::Cancelled, Failure::FileChanged, Failure::Conflict] {
        let run = Run::new();
        let original = format!("{}{{", codex_pair());
        run.put("first.jsonl", &original);
        run.put("wire.jsonl", row(WIRE, 2));
        run.put("writer.jsonl", &codex_pair());
        let db = run.ledger();
        let selected = || {
            vec![
                run.codex("first.jsonl", "first"),
                run.kimi("wire.jsonl", "second"),
            ]
        };
        let failed = scan_files(&db, selected(), |i, _| {
            if i == 1 {
                match expected {
                    Failure::Cancelled => return Break(()),
                    Failure::FileChanged => run.put("first.jsonl", &format!("{}[", codex_pair())),
                    Failure::Conflict => {
                        let sync = sync_once(&db, &mut [run.codex("writer.jsonl", "writer")]);
                        assert_eq!(sync.codex.effects().inserted, 1);
                    }
                    _ => unreachable!(),
                }
            }
            Continue(())
        });
        assert_eq!(failed.unwrap_err(), expected);
        drop(db);
        let reopened = run.ledger();
        assert_eq!(reopened.cursor("codex", "first").unwrap(), 0);
        assert_eq!(reopened.cursor("kimi", "second").unwrap(), 0);
        assert_eq!(reopened.last_sync_success_ms(Source::Kimi).unwrap(), None);
        let fresh = scan_files(&reopened, selected(), |_, _| Continue(())).unwrap();
        assert_eq!(fresh.kimi.added.known_tokens, Some(120));
        assert_eq!(fresh.codex.files[0].outcome, Outcome::AwaitingLine);
        assert_eq!(
            fresh.codex.added.known_tokens,
            if expected == Failure::Conflict {
                None
            } else {
                Some(90)
            }
        );
    }
}

#[test]
fn conflicting_evidence_rolls_back_prior_batches_without_losing_a_sibling_or_existing_pending() {
    let run = Run::new();
    run.put("child.jsonl", CHILD);
    let seeded = sync_once(&run.ledger(), &mut [fork(&run, "child.jsonl", true)]);
    assert_eq!(seeded.codex.effects().pending_added, 1);
    run.put("live.jsonl", &codex_pair());
    let response = row(ROLLOUT, 3);
    let independent = response.replace("synthetic-response-c", "separate-response");
    let conflict = response.replace("fixture-model", "disputed-model");
    let prefix = format!(
        "{}{independent}{}",
        row(ROLLOUT, 1),
        "{\"type\":\"ignored\"}\n".repeat(254)
    );
    run.put("broken.jsonl", &format!("{prefix}{conflict}"));
    run.put("next.jsonl", &format!("{}{independent}", row(ROLLOUT, 1)));
    let result = scan_files(
        &run.ledger(),
        vec![
            run.codex("live.jsonl", "live"),
            run.codex("broken.jsonl", "broken"),
            run.codex("next.jsonl", "next"),
        ],
        |_, _| Continue(()),
    )
    .unwrap()
    .codex;
    assert_eq!(
        result.files[1].outcome,
        Outcome::Failed(Failure::BatchRejected)
    );
    assert_eq!(result.files[1].effects, Effects::default());
    assert_eq!(result.files[2].effects.inserted, 1);
    assert_eq!(result.coverage().complete_lines, 4);
    assert_eq!(result.added.known_tokens, Some(180));
    assert_eq!(result.effects().pending_added, 0);
    assert_eq!(result.pending, Some(1));
    assert_eq!(result.status(), Status::Incomplete);
    let db = run.ledger();
    assert!(db.pending("codex", "remainder").unwrap().is_some());
    assert!(db.get("codex", "separate-response").unwrap().is_none());
    assert_eq!(
        db.last_sync_success_ms(Source::Codex).unwrap(),
        seeded.codex.last_success_ms
    );
}
