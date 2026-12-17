use super::*;
use agent_usage_monitor::discovery::{Discovery, FileChange, HistoryRead};
use std::io::Write;

fn list(run: &Run) -> Discovery {
    discover(Roots {
        kimi: None,
        codex: Some(&run.0.join("codex")),
    })
}

fn readonly(run: &Run) -> Ledger {
    Ledger::open_dashboard_readonly(&run.0.join("usage.sqlite3"))
        .unwrap()
        .unwrap()
}

fn archive(run: &Run) {
    fs::create_dir_all(run.0.join("codex/archived_sessions")).unwrap();
    fs::rename(run.0.join(LIVE), run.0.join(ARCHIVE)).unwrap();
}

fn append(run: &Run, path: &str, bytes: &[u8]) {
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(run.0.join(path))
        .unwrap();
    let mtime = file.metadata().unwrap().modified().unwrap();
    file.write_all(bytes).unwrap();
    file.set_modified(mtime).unwrap();
    assert_eq!(file.metadata().unwrap().modified().unwrap(), mtime);
}

#[test]
fn moved_to_archive_resumes_from_the_ledger_not_the_last_preview() {
    let run = Run::new();
    run.put(LIVE, &codex_pair());
    let initial = list(&run);
    let generation = initial.files()[0].stream();
    let seed = sync_once(&run.ledger(), &mut [run.codex(LIVE, generation)]);
    assert_eq!(seed.codex.effects().inserted, 1);
    let from = codex_pair().len() as u64;
    let next = row(ROLLOUT, 3).replace("synthetic-response-c", "another-response");
    append(&run, LIVE, next.as_bytes());
    let before_move = list(&run);
    let before = before_move
        .preview(&readonly(&run), proof, |_, _| Continue(()))
        .unwrap();
    assert_eq!(before.scan.codex.added.known_tokens, Some(90));
    archive(&run);
    let current = list(&run);
    let db = readonly(&run);
    let preview = current
        .preview(
            &db,
            |candidate| {
                assert_eq!(candidate.area(), Area::Archive);
                assert_eq!(candidate.stream(), generation);
                Some(Evidence::Codex(Box::new(move |offset| {
                    assert_eq!(offset, from, "already booked response must not be decoded");
                    Some(codex::Binding::Response)
                })))
            },
            |_, _| Continue(()),
        )
        .unwrap();
    let check = preview.reconcile(Source::Codex, Some(&before_move));
    assert_eq!(check.files.len(), 1);
    assert_eq!(check.files[0].index, 0);
    assert_eq!(
        check.files[0].change,
        FileChange::Moved {
            previous: 0,
            from: Area::Sessions
        }
    );
    assert_eq!(check.files[0].read, HistoryRead::Resumed { from });
    assert_eq!(check.missing, Some(vec![]));
    assert!(!check.needs_review);
    assert_eq!(preview.scan.codex.coverage().complete_lines, 1);
    assert_eq!(preview.scan.codex.added.known_tokens, Some(90));
    assert_eq!(db.cursor("codex", generation).unwrap(), from);
    assert!(db.get("codex", "another-response").unwrap().is_none());
    assert_eq!(
        db.last_sync_success_ms(Source::Codex).unwrap(),
        seed.codex.last_success_ms
    );
    drop(db);

    let stored = sync_once(&run.ledger(), &mut [run.codex(ARCHIVE, generation)]);
    assert_eq!(stored.codex.effects(), preview.scan.codex.effects());
    assert_eq!(stored.codex.confirmed_lines(), 1);
    let db = readonly(&run);
    let again = list(&run);
    let settled = again.preview(&db, proof, |_, _| Continue(())).unwrap();
    assert_eq!(settled.scan.codex.coverage().complete_lines, 0);
    assert_eq!(settled.scan.codex.added.records, 0);
    assert_eq!(
        settled.reconcile(Source::Codex, None).files[0].read,
        HistoryRead::CaughtUp {
            through: from + next.len() as u64
        }
    );
    let rows = db.events_between(i64::MIN, i64::MAX).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.tokens.output == Some(90)));
}

#[test]
fn rotation_keeps_the_old_generation_in_archive_but_never_lends_its_binding_to_the_new_one() {
    let run = Run::new();
    run.put(LIVE, &codex_pair());
    let previous = list(&run);
    let old = previous.files()[0].stream();
    let seed = sync_once(&run.ledger(), &mut [run.codex(LIVE, old)]);
    assert_eq!(seed.codex.effects().inserted, 1);
    archive(&run);
    run.put(
        LIVE,
        &codex_pair().replace("synthetic-response-c", "synthetic-response-d"),
    );
    let current = list(&run);
    assert_ne!(current.files()[0].stream(), old);
    let db = readonly(&run);
    let denied = current
        .preview(
            &db,
            |file| {
                if file.stream() == old {
                    proof(file)
                } else {
                    None
                }
            },
            |_, _| Continue(()),
        )
        .unwrap();
    let check = denied.reconcile(Source::Codex, Some(&previous));
    assert_eq!(check.files[0].change, FileChange::Replaced { previous: 0 });
    assert_eq!(
        check.files[0].read,
        HistoryRead::Excluded(Failure::Unsupported)
    );
    assert_eq!(
        check.files[1].change,
        FileChange::Moved {
            previous: 0,
            from: Area::Sessions
        }
    );
    assert_eq!(
        check.files[1].read,
        HistoryRead::CaughtUp {
            through: codex_pair().len() as u64
        }
    );
    assert_eq!(check.missing, Some(vec![]));
    assert!(check.needs_review);
    assert_eq!(denied.scan.codex.added.records, 0);
    let allowed = current.preview(&db, proof, |_, _| Continue(())).unwrap();
    let check = allowed.reconcile(Source::Codex, Some(&previous));
    assert_eq!(check.files[0].read, HistoryRead::FromStart);
    assert!(!check.needs_review);
    assert_eq!(allowed.scan.codex.coverage().complete_lines, 2);
    assert_eq!(allowed.scan.codex.added.known_tokens, Some(90));
    assert_eq!(db.cursor("codex", current.files()[0].stream()).unwrap(), 0);
    assert_eq!(db.events_between(i64::MIN, i64::MAX).unwrap().len(), 1);
}

#[test]
fn an_archive_copy_has_its_own_position_but_repeated_event_keys_are_not_new_usage() {
    let run = Run::new();
    run.put(LIVE, &codex_pair());
    let previous = list(&run);
    let generation = previous.files()[0].stream();
    let seed = sync_once(&run.ledger(), &mut [run.codex(LIVE, generation)]);
    assert_eq!(seed.codex.effects().inserted, 1);
    fs::create_dir(run.0.join("codex/archived_sessions")).unwrap();
    fs::copy(run.0.join(LIVE), run.0.join(ARCHIVE)).unwrap();
    let current = list(&run);
    let db = readonly(&run);
    let preview = current.preview(&db, proof, |_, _| Continue(())).unwrap();
    let check = preview.reconcile(Source::Codex, Some(&previous));
    assert_eq!(check.files[0].change, FileChange::Same { previous: 0 });
    assert_eq!(check.files[1].change, FileChange::Appeared);
    assert_eq!(check.files[1].read, HistoryRead::FromStart);
    assert_eq!(check.missing, Some(vec![]));
    assert_eq!(preview.scan.codex.coverage().complete_lines, 2);
    assert_eq!(preview.scan.codex.effects(), Default::default());
    assert_eq!(preview.scan.codex.added.records, 0);
    assert_eq!(preview.scan.codex.added.known_tokens, None);
    assert_eq!(db.cursor("codex", current.files()[1].stream()).unwrap(), 0);
    let restarted = preview.reconcile(Source::Codex, None);
    assert_eq!(restarted.missing, None);
    assert_eq!(restarted.files[0].change, FileChange::Uncompared);
    assert_eq!(restarted.files[0].read, check.files[0].read);
}

#[test]
fn an_unverifiable_prefix_requires_repreview_without_binding_or_rewinding_the_file() {
    let run = Run::new();
    let original = codex_pair();
    let from = original.len() as u64;
    run.put(LIVE, &original);
    let first = list(&run);
    let stream = first.files()[0].stream();
    let seed = sync_once(&run.ledger(), &mut [run.codex(LIVE, stream)]);
    let revision = readonly(&run).source_revision("codex").unwrap();
    let mtime = fs::metadata(run.0.join(LIVE)).unwrap().modified().unwrap();
    run.put(
        ARCHIVE,
        &original.replace("synthetic-response-c", "unrelated"),
    );
    let changed = original.replace("synthetic-response-c", "synthetic-response-d");
    let extra = row(ROLLOUT, 3).replace("synthetic-response-c", "after-repair");
    assert_eq!(changed.len(), original.len());
    for content in [
        row(ROLLOUT, 1),
        changed.as_str(),
        &format!("{changed}{extra}"),
    ] {
        run.put(LIVE, content);
        let file = fs::OpenOptions::new()
            .write(true)
            .open(run.0.join(LIVE))
            .unwrap();
        file.set_modified(mtime).unwrap();
        assert_eq!(file.metadata().unwrap().modified().unwrap(), mtime);
        let current = list(&run);
        assert_eq!(current.files()[0].stream(), stream);
        let db = readonly(&run);
        let preview = current
            .preview(
                &db,
                |f| {
                    if f.area() == Area::Sessions {
                        Some(Evidence::Codex(Box::new(|_| {
                            panic!("do not bind when the prefix changed")
                        })))
                    } else {
                        proof(f)
                    }
                },
                |_, _| Continue(()),
            )
            .unwrap();
        let check = preview.reconcile(Source::Codex, Some(&first));
        assert_eq!(check.files[0].read, HistoryRead::RepreviewRequired);
        assert!(check.needs_review);
        assert_eq!(preview.status(Source::Codex), Status::Incomplete);
        assert_eq!(preview.scan.codex.coverage().excluded_files, 1);
        assert_eq!(preview.scan.codex.added.known_tokens, Some(90));
        assert_eq!(db.source_revision("codex").unwrap(), revision);
        assert_eq!(db.cursor("codex", stream).unwrap(), from);
        assert_eq!(
            db.last_sync_success_ms(Source::Codex).unwrap(),
            seed.codex.last_success_ms
        );
        assert_eq!(
            db.get("codex", "synthetic-response-c")
                .unwrap()
                .unwrap()
                .tokens
                .output,
            Some(90)
        );
        assert!(db.get("codex", "synthetic-response-d").unwrap().is_none());
    }
    run.put(LIVE, &format!("{original}{extra}"));
    let repaired = list(&run);
    let preview = repaired
        .preview(&readonly(&run), proof, |_, _| Continue(()))
        .unwrap();
    let check = preview.reconcile(Source::Codex, None);
    assert_eq!(check.files[0].read, HistoryRead::Resumed { from });
    assert!(!check.needs_review);
    assert_eq!(preview.scan.codex.added.known_tokens, Some(180));
}

#[test]
fn missing_generations_require_review_without_losing_their_checkpoint_when_they_return() {
    let run = Run::new();
    run.put(MAIN, row(WIRE, 2));
    run.put(LIVE, &codex_pair());
    let first = discover(Roots {
        kimi: Some(&run.0.join("kimi")),
        codex: Some(&run.0.join("codex")),
    });
    let generation = first.files()[1].stream();
    let seed = sync_once(&run.ledger(), &mut [run.codex(LIVE, generation)]);
    let from = codex_pair().len() as u64;
    fs::rename(run.0.join(LIVE), run.0.join("away")).unwrap();
    let empty = list(&run);
    let preview = empty
        .preview(&readonly(&run), proof, |_, _| Continue(()))
        .unwrap();
    let check = preview.reconcile(Source::Codex, Some(&first));
    assert_eq!(preview.status(Source::Codex), Status::ReadThrough);
    assert_eq!(check.missing, Some(vec![1]));
    assert!(check.needs_review);
    assert_eq!(preview.scan.codex.added.known_tokens, None);
    assert_eq!(preview.scan.codex.removed.records, 0);
    append(
        &run,
        "away",
        row(ROLLOUT, 3)
            .replace("synthetic-response-c", "late")
            .as_bytes(),
    );
    fs::rename(run.0.join("away"), run.0.join(LIVE)).unwrap();
    let returned = list(&run);
    let db = readonly(&run);
    let preview = returned.preview(&db, proof, |_, _| Continue(())).unwrap();
    let check = preview.reconcile(Source::Codex, Some(&empty));
    assert_eq!(check.files[0].change, FileChange::Appeared);
    assert_eq!(check.files[0].read, HistoryRead::Resumed { from });
    assert!(!check.needs_review);
    assert_eq!(preview.scan.codex.added.known_tokens, Some(90));
    assert_eq!(db.cursor("codex", generation).unwrap(), from);
    assert_eq!(
        db.last_sync_success_ms(Source::Codex).unwrap(),
        seed.codex.last_success_ms
    );
    assert_eq!(db.events_between(i64::MIN, i64::MAX).unwrap().len(), 1);
}

#[test]
fn an_unselected_unreadable_or_different_home_never_claims_a_generation_disappeared() {
    let run = Run::new();
    run.put(LIVE, &codex_pair());
    run.put(ARCHIVE, &codex_pair());
    let complete = list(&run);
    let db = run.ledger();
    let other = run.0.join("other-private-home");
    fs::create_dir_all(other.join("sessions")).unwrap();
    let switched = discover(Roots {
        kimi: None,
        codex: Some(&other),
    });
    assert!(!format!("{switched:?}").contains("other-private-home"));
    let none = discover(Roots::default());
    let good = complete.preview(&db, proof, |_, _| Continue(())).unwrap();
    fs::rename(run.0.join("codex/archived_sessions"), run.0.join("held")).unwrap();
    run.put("codex/archived_sessions", "not a directory");
    let partial = list(&run);
    for other in [&none, &switched, &partial] {
        let preview = other.preview(&db, proof, |_, _| Continue(())).unwrap();
        let check = preview.reconcile(Source::Codex, Some(&complete));
        assert_eq!(check.missing, None);
        let reverse = good.reconcile(Source::Codex, Some(other));
        assert_eq!(reverse.missing, None);
        assert_eq!(reverse.files[0].change, FileChange::Uncompared);
    }
    let preview = partial.preview(&db, proof, |_, _| Continue(())).unwrap();
    let check = preview.reconcile(Source::Codex, Some(&complete));
    assert!(check.needs_review);
    assert_eq!(preview.scan.codex.added.known_tokens, Some(90));
    assert_eq!(preview.status(Source::Codex), Status::Incomplete);
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), None);
}

#[test]
fn a_torn_kimi_append_only_enters_history_after_lf_and_does_not_hide_an_earlier_gap() {
    let run = Run::new();
    let prefix = format!("invalid\n{}", row(WIRE, 2));
    let from = prefix.len() as u64;
    run.put(MAIN, &prefix);
    let discover_kimi = || {
        discover(Roots {
            kimi: Some(&run.0.join("kimi")),
            codex: None,
        })
    };
    let first = discover_kimi();
    let stream = first.files()[0].stream();
    let seed = sync_once(&run.ledger(), &mut [run.kimi(MAIN, stream)]);
    assert_eq!(seed.kimi.effects().inserted, 1);
    assert_eq!(seed.kimi.effects().isolated_added, 1);
    let line = row(WIRE, 3)
        .replacen('{', "{\"note\":\"合成\",", 1)
        .replace('\n', "\r\n");
    let split = line.find('合').unwrap() + 1;
    let body = line.as_bytes();
    let no_binding =
        |_: &Candidate| Some(Evidence::Kimi(Box::new(|_, _| panic!("no complete line"))));
    append(&run, MAIN, &body[..split]);
    let torn = discover_kimi();
    let preview = torn
        .preview(&readonly(&run), no_binding, |_, _| Continue(()))
        .unwrap();
    assert_eq!(preview.scan.kimi.coverage().tail_bytes, split as u128);
    assert_eq!(preview.scan.kimi.coverage().flagged_lines, 0);
    assert_eq!(preview.scan.kimi.added.records, 0);
    append(&run, MAIN, &body[split..body.len() - 1]);
    let before_lf = discover_kimi();
    append(&run, MAIN, b"\n");
    let frozen = before_lf
        .preview(&readonly(&run), no_binding, |_, _| Continue(()))
        .unwrap();
    assert_eq!(frozen.scan.kimi.files[0].outcome, Outcome::AwaitingLine);
    assert!(frozen.scan.kimi.files[0].appended);
    assert_eq!(frozen.scan.kimi.coverage().complete_lines, 0);
    let full = discover_kimi();
    let db = readonly(&run);
    let preview = full
        .preview(
            &db,
            |_| {
                Some(Evidence::Kimi(Box::new(move |at, kind| {
                    assert_eq!((at, kind), (from, kimi::Kind::StepEnd));
                    Some(kimi::Binding::Independent(kimi::Identity {
                        key: "second-kimi".into(),
                        session: "synthetic".into(),
                        agent: None,
                        parent_agent: None,
                    }))
                })))
            },
            |_, _| Continue(()),
        )
        .unwrap();
    let check = preview.reconcile(Source::Kimi, Some(&before_lf));
    assert_eq!(check.files[0].change, FileChange::Same { previous: 0 });
    assert_eq!(check.files[0].read, HistoryRead::Resumed { from });
    assert_eq!(preview.status(Source::Kimi), Status::ReadThrough);
    assert_eq!(preview.scan.kimi.coverage().complete_lines, 1);
    assert_eq!(preview.scan.kimi.coverage().flagged_lines, 0);
    assert_eq!(preview.scan.kimi.added.known_tokens, Some(80));
    assert_eq!(preview.scan.kimi.pending, Some(0));
    assert!(check.needs_review, "the confirmed quarantine still exists");
    assert_eq!(preview.scan.kimi.files[0].prior_isolated, Some(1));
    assert_eq!(db.cursor("kimi", stream).unwrap(), from);
    assert_eq!(db.kimi_deferred_count().unwrap(), 1);
    assert!(db.get("kimi", "second-kimi").unwrap().is_none());
}

#[test]
fn a_codex_gap_survives_archive_and_reopen_without_charging_the_cross_gap_delta() {
    let run = Run::new();
    let header = row(ROLLOUT, 1);
    let counter = row(ROLLOUT, 4);
    let prefix = format!("{header}{counter}bad\n");
    let from = prefix.len() as u64;
    run.put(LIVE, &prefix);
    let first = list(&run);
    let generation = first.files()[0].stream();
    let seed = SelectedFile::codex(
        codex::Input {
            root: &run.0,
            relative_jsonl: Path::new(LIVE),
            stream: generation,
        },
        |_| {
            Some(codex::Binding::Count {
                last: None,
                total: Some(codex::Total::Checkpoint {
                    key: "start".into(),
                }),
            })
        },
    );
    assert_eq!(
        sync_once(&run.ledger(), &mut [seed])
            .codex
            .effects()
            .isolated_added,
        1
    );
    archive(&run);
    let still = list(&run);
    let quiet = still
        .preview(&readonly(&run), proof, |_, _| Continue(()))
        .unwrap();
    assert_eq!(quiet.scan.codex.files[0].prior_isolated, Some(1));
    assert_eq!(quiet.scan.codex.coverage().flagged_lines, 0);
    assert!(quiet.reconcile(Source::Codex, Some(&first)).needs_review);
    let end = counter.replace("90", "99");
    append(
        &run,
        ARCHIVE,
        format!("{end}{}", row(ROLLOUT, 3)).as_bytes(),
    );
    let later = list(&run);
    let db = readonly(&run);
    let preview = later
        .preview(
            &db,
            |_| {
                Some(Evidence::Codex(Box::new(move |at| {
                    Some(if at == from {
                        codex::Binding::Count {
                            last: None,
                            total: Some(codex::Total::Interval {
                                key: "end".into(),
                                baseline: "start".into(),
                                continuity: codex::Continuity::SameThread,
                                covered_responses: Some(vec![]),
                            }),
                        }
                    } else {
                        codex::Binding::Response
                    })
                })))
            },
            |_, _| Continue(()),
        )
        .unwrap();
    let check = preview.reconcile(Source::Codex, None);
    assert_eq!(check.files[0].read, HistoryRead::Resumed { from });
    assert_eq!(preview.scan.codex.added.known_tokens, Some(90));
    assert_eq!(preview.scan.codex.pending, Some(1));
    assert_eq!(preview.scan.codex.effects().isolated_added, 0);
    assert_eq!(db.codex_gap_count(generation).unwrap(), 1);
    assert_eq!(db.baseline("codex", "start").unwrap(), Some(90));
    assert_eq!(db.baseline("codex", "end").unwrap(), None);
    assert_eq!(db.cursor("codex", generation).unwrap(), from);
}
