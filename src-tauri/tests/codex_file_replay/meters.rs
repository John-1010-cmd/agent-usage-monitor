use super::*;
use agent_usage_monitor::{
    codex::{PayloadEvidence, PayloadField, Total},
    ledger::Effects,
    sync::{SelectedFile, Status, sync_once},
};

const METERS: &str = include_str!("../fixtures/codex-meters/rollout.jsonl");
const FILE: &str = "rollout.jsonl";
fn line(n: usize) -> &'static str {
    METERS.split_inclusive('\n').nth(n - 1).unwrap()
}
fn evidence(field: PayloadField, response: &str) -> Binding {
    Binding::Payload(PayloadEvidence {
        field,
        thread: "demo-thread".into(),
        response: response.into(),
        turn: Some("demo-turn".into()),
        input_is_total: true,
        timestamp_is_completion: field == PayloadField::Usage,
    })
}
fn count() -> Binding {
    Binding::Count {
        last: Some(Last::Paired {
            key: "paired-a".into(),
            response: "demo-a".into(),
        }),
        total: Some(Total::Checkpoint {
            key: "checkpoint-a".into(),
        }),
    }
}
fn bind(offset: u64) -> Option<Binding> {
    let n = METERS[..offset as usize].lines().count() + 1;
    Some(match n {
        2 => count(),
        3 => evidence(PayloadField::TokenUsage, "demo-a"),
        4 => evidence(PayloadField::Usage, "demo-a"),
        5 => evidence(PayloadField::Usage, "demo-b"),
        _ => panic!("non-meter record requested evidence"),
    })
}

#[test]
fn three_explicitly_linked_meters_book_once_and_the_identical_second_call_stays_separate() {
    let run = Run::new();
    run.append(FILE, METERS);
    let report = sync_once(
        &run.ledger(),
        &mut [SelectedFile::codex(run.input(FILE, "live"), bind)],
    );
    assert_eq!(report.codex.status(), Status::ReadThrough);
    assert_eq!(report.codex.confirmed_lines(), 5);
    assert_eq!(
        report.codex.effects(),
        Effects {
            inserted: 2,
            ..Default::default()
        }
    );
    let db = run.ledger();
    let rows = db.events_between(i64::MIN, i64::MAX).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(db.baseline("codex", "checkpoint-a").unwrap(), Some(110));
    assert!(db.pending("codex", "paired-a").unwrap().is_none());
    assert!(db.get("codex", "paired-a").unwrap().is_none());
    for (row, key) in rows.iter().zip(["demo-a", "demo-b"]) {
        assert_eq!(row.key, key);
        assert_eq!(row.response.as_deref(), Some(key));
        assert_eq!(row.session.as_deref(), Some("demo-thread"));
        assert_eq!(row.occurred_at_ms, Some(1_735_689_603_000));
        assert_eq!(row.raw_model.as_deref(), Some("synthetic-meters"));
        assert_eq!(
            row.tokens,
            Tokens {
                total_input: Some(40),
                cache_read: Some(16),
                output: Some(10),
                ..Default::default()
            }
        );
        assert_eq!(row.tokens.known_total().unwrap(), (50, true));
        assert!(row.charge.is_none());
    }
    drop(db);
    let replay = sync_once(
        &run.ledger(),
        &mut [SelectedFile::codex(run.input(FILE, "archive"), bind)],
    );
    assert_eq!(replay.codex.confirmed_lines(), 5);
    assert_eq!(replay.codex.effects(), Effects::default());
    assert_eq!(
        run.ledger().events_between(i64::MIN, i64::MAX).unwrap(),
        rows
    );
}

#[test]
fn count_then_receipt_then_details_correct_the_same_row_across_reopens() {
    use agent_usage_monitor::{
        dashboard::{Mode, ReadError, Request, Source},
        dashboard_data::DashboardData,
    };
    let run = Run::new();
    let sync = || {
        sync_once(
            &run.ledger(),
            &mut [SelectedFile::codex(run.input(FILE, "live"), bind)],
        )
        .codex
    };
    run.append(FILE, &[line(1), line(2)].concat());
    assert_eq!(
        sync().effects(),
        Effects {
            pending_added: 1,
            ..Default::default()
        }
    );
    assert!(run.ledger().get("codex", "demo-a").unwrap().is_none());
    let (start, end) = line(4).split_at(line(4).len() - 2);
    run.append(FILE, &[line(3), start].concat());
    let partial = sync();
    assert_eq!(partial.status(), Status::Incomplete);
    assert_eq!(
        partial.effects(),
        Effects {
            inserted: 1,
            pending_resolved: 1,
            ..Default::default()
        }
    );
    assert_eq!(
        partial.files[0].through,
        Some((line(1).len() + line(2).len() + line(3).len()) as u64)
    );
    let row = run.ledger().get("codex", "demo-a").unwrap().unwrap();
    assert_eq!((row.raw_model.as_deref(), row.occurred_at_ms), (None, None));
    let request = Request {
        mode: Mode::Local,
        source: Source::Codex,
        page: 1,
        snapshot: None,
    };
    let frozen = run.ledger().read_dashboard(&request).unwrap();
    assert!(frozen.rows.is_empty());
    run.append(FILE, &[end, line(5)].concat());
    let settled = sync();
    assert_eq!(settled.status(), Status::ReadThrough, "{settled:?}");
    assert_eq!(
        settled.effects(),
        Effects {
            inserted: 1,
            corrected: 1,
            ..Default::default()
        }
    );
    let db = run.ledger();
    let enriched = db.get("codex", "demo-a").unwrap().unwrap();
    assert_eq!(enriched.tokens, row.tokens);
    assert_eq!(enriched.first_ingest_seq, row.first_ingest_seq);
    assert_eq!(enriched.revision, row.revision + 1);
    assert_eq!(enriched.raw_model.as_deref(), Some("synthetic-meters"));
    assert_eq!(enriched.occurred_at_ms, Some(1_735_689_603_000));
    assert_eq!(db.historical_revision().unwrap(), 1);
    let data = DashboardData::new(run.0.join("usage.sqlite3"));
    assert_eq!(
        data.read(&Request {
            snapshot: Some(frozen.snapshot),
            ..request.clone()
        })
        .unwrap_err(),
        ReadError::SnapshotExpired
    );
    let page = db.read_dashboard(&request).unwrap();
    assert_eq!(page.summary.known_tokens, "100");
    assert_eq!(page.summary.priced_records, 0);
    drop(db);
    assert_eq!(sync().confirmed_lines(), 0);
    let rescan = sync_once(
        &run.ledger(),
        &mut [SelectedFile::codex(run.input(FILE, "again"), bind)],
    );
    assert_eq!(rescan.codex.status(), Status::ReadThrough);
    assert_eq!(rescan.codex.effects(), Effects::default());
    assert_eq!(run.ledger().get("codex", "demo-a").unwrap(), Some(enriched));
}

#[test]
fn unsupported_shapes_mismatched_identity_and_impossible_totals_reject_the_whole_batch() {
    use agent_usage_monitor::sync::{Failure, Outcome};
    let prefix = [line(1), line(2), line(3)].concat();
    for (case, changed) in [
        (
            "reasoning exceeds output",
            line(4).replace(
                "\"reasoning_output_tokens\":3",
                "\"reasoning_output_tokens\":11",
            ),
        ),
        (
            "negative reasoning",
            line(4).replace(
                "\"reasoning_output_tokens\":3",
                "\"reasoning_output_tokens\":-1",
            ),
        ),
        (
            "conflicting cache fields",
            line(4).replace(
                "\"cached_input_tokens\":16",
                "\"cached_input_tokens\":16,\"input_tokens_details\":{\"cached_tokens\":4}",
            ),
        ),
        (
            "cache exceeds total",
            line(4).replace("\"cached_input_tokens\":16", "\"cached_input_tokens\":41"),
        ),
        (
            "wrong total",
            line(4).replace("\"total_tokens\":50", "\"total_tokens\":53"),
        ),
        (
            "different thread",
            line(4).replace("\"thread_id\":\"demo-thread\"", "\"thread_id\":\"other\""),
        ),
        (
            "different session",
            line(4).replace("\"session_id\":\"demo-thread\"", "\"session_id\":\"other\""),
        ),
        ("different response", line(4).replace("demo-a", "other")),
        ("different turn", line(4).replace("demo-turn", "other")),
        (
            "mixed meters",
            line(4).replace(
                "\"usage\":{",
                "\"token_usage\":{\"output_tokens\":10},\"usage\":{",
            ),
        ),
        (
            "wrong field",
            line(4).replace("\"usage\":", "\"token_usage\":"),
        ),
        (
            "duplicate field",
            line(4).replace(
                "\"output_tokens\":10",
                "\"output_tokens\":10,\"output_tokens\":10",
            ),
        ),
        (
            "positional usage",
            line(4).replace("\"usage\":{", "\"usage\":[10],\"other\":{"),
        ),
    ] {
        let run = Run::new();
        run.append(FILE, &format!("{prefix}{changed}"));
        let report = sync_once(
            &run.ledger(),
            &mut [SelectedFile::codex(run.input(FILE, "bad"), bind)],
        );
        assert_eq!(
            report.codex.files[0].outcome,
            Outcome::Failed(Failure::RecordRejected {
                offset: prefix.len() as u64
            }),
            "{case}"
        );
        assert_eq!(report.codex.effects(), Effects::default());
        assert_eq!(report.codex.last_success_ms, None);
        let db = run.ledger();
        assert_eq!(db.cursor("codex", "bad").unwrap(), 0);
        assert_eq!(db.baseline("codex", "checkpoint-a").unwrap(), None);
        assert!(db.get("codex", "demo-a").unwrap().is_none());
    }
}

#[test]
fn a_childs_explicit_response_is_not_billed_again_when_its_parent_checkpoint_arrives() {
    use agent_usage_monitor::codex::Continuity;
    let run = Run::new();
    let child_header = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"demo-thread\",\"forked_from_id\":\"demo-parent\"}}\n";
    let child_total = line(2).replace("\"output_tokens\":110", "\"output_tokens\":130");
    let child = [child_header, line(3), line(4), &child_total].concat();
    let child_bind = |offset: u64| {
        Some(match child[..offset as usize].lines().count() {
            1 => evidence(PayloadField::TokenUsage, "demo-a"),
            2 => evidence(PayloadField::Usage, "demo-a"),
            3 => Binding::Count {
                last: Some(Last::Paired {
                    key: "count-of-a".into(),
                    response: "demo-a".into(),
                }),
                total: Some(Total::Interval {
                    key: "child-remainder".into(),
                    baseline: "fork".into(),
                    continuity: Continuity::AttestedFork {
                        parent_thread: "demo-parent".into(),
                    },
                    covered_responses: Some(vec!["demo-a".into()]),
                }),
            },
            _ => panic!("unexpected line"),
        })
    };
    run.append(FILE, &child);
    let early = sync_once(
        &run.ledger(),
        &mut [SelectedFile::codex(run.input(FILE, "child"), child_bind)],
    );
    assert_eq!(
        early.codex.effects(),
        Effects {
            inserted: 1,
            pending_added: 1,
            ..Default::default()
        }
    );
    let response = run.ledger().get("codex", "demo-a").unwrap().unwrap();
    assert_eq!(response.tokens.output, Some(10));
    assert_eq!(
        run.ledger()
            .pending("codex", "child-remainder")
            .unwrap()
            .unwrap()
            .dependency_key,
        "fork"
    );
    fs::remove_file(run.0.join(FILE)).unwrap();
    run.append(
        "parent.jsonl",
        &line(1).replace("demo-thread", "demo-parent"),
    );
    run.append("parent.jsonl","{\"type\":\"event_msg\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"output_tokens\":100},\"total_token_usage\":{\"output_tokens\":100}}}}\n");
    let parent = sync_once(
        &run.ledger(),
        &mut [SelectedFile::codex(
            run.input("parent.jsonl", "parent"),
            |_| {
                Some(Binding::Count {
                    last: Some(Last::Independent {
                        key: "parent-output".into(),
                    }),
                    total: Some(Total::Checkpoint { key: "fork".into() }),
                })
            },
        )],
    );
    assert_eq!(
        parent.codex.effects(),
        Effects {
            inserted: 2,
            pending_resolved: 1,
            ..Default::default()
        }
    );
    let db = run.ledger();
    let settled = db.events_between(i64::MIN, i64::MAX).unwrap();
    assert_eq!(settled.len(), 3);
    assert_eq!(
        settled
            .iter()
            .map(|r| r.tokens.output.unwrap())
            .sum::<u64>(),
        130
    );
    let remainder = db.get("codex", "child-remainder").unwrap().unwrap();
    assert_eq!(
        remainder.tokens,
        Tokens {
            output: Some(20),
            ..Default::default()
        }
    );
    assert_eq!(remainder.session.as_deref(), Some("demo-thread"));
    assert_eq!(remainder.response, None);
    assert_eq!(remainder.raw_model, None);
    assert_eq!(db.get("codex", "demo-a").unwrap(), Some(response));
    drop(db);
    run.append("archive.jsonl", &child);
    let repeat = sync_once(
        &run.ledger(),
        &mut [SelectedFile::codex(
            run.input("archive.jsonl", "archive"),
            child_bind,
        )],
    );
    assert_eq!(repeat.codex.status(), Status::ReadThrough);
    assert_eq!(repeat.codex.effects(), Effects::default());
    assert_eq!(
        run.ledger().events_between(i64::MIN, i64::MAX).unwrap(),
        settled
    );
}

#[test]
fn a_declared_fork_cannot_be_rebound_to_a_different_parent_after_restart() {
    use agent_usage_monitor::codex::Continuity;
    let run = Run::new();
    let header = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"demo-thread\",\"forked_from_id\":\"demo-parent\"}}\n";
    run.append(FILE, header);
    replay_file(&run.ledger(), run.input(FILE, "child"), |_| {
        panic!("metadata must not invent a count")
    })
    .unwrap();
    run.append(FILE, line(2));
    let select = |parent: &'static str| {
        SelectedFile::codex(run.input(FILE, "child"), move |_| {
            Some(Binding::Count {
                last: None,
                total: Some(Total::Interval {
                    key: "pending-child".into(),
                    baseline: "still-missing".into(),
                    continuity: Continuity::AttestedFork {
                        parent_thread: parent.into(),
                    },
                    covered_responses: Some(vec![]),
                }),
            })
        })
    };
    let rejected = sync_once(&run.ledger(), &mut [select("not-the-parent")]);
    assert_eq!(rejected.codex.status(), Status::Failed);
    assert_eq!(rejected.codex.effects(), Effects::default());
    assert_eq!(
        run.ledger().cursor("codex", "child").unwrap(),
        header.len() as u64
    );
    assert!(
        run.ledger()
            .baseline("codex", "pending-child")
            .unwrap()
            .is_none()
    );
    let corrected = sync_once(&run.ledger(), &mut [select("demo-parent")]);
    assert_eq!(
        corrected.codex.effects(),
        Effects {
            pending_added: 1,
            ..Default::default()
        }
    );
    assert!(
        run.ledger()
            .get("codex", "pending-child")
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_disputed_duplicate_cannot_replace_a_booking_or_commit_earlier_rows_in_the_same_batch() {
    use agent_usage_monitor::sync::{Failure, Outcome};
    for changed in [
        line(4).replace("synthetic-meters", "other-model"),
        line(4)
            .replace("\"output_tokens\":10", "\"output_tokens\":9")
            .replace("\"total_tokens\":50", "\"total_tokens\":49"),
        line(4).replace("\"cached_input_tokens\":16", "\"cached_input_tokens\":14"),
        line(4).replace("00:00:03Z", "00:00:04Z"),
    ] {
        let run = Run::new();
        run.append(FILE, &[line(1), line(4)].concat());
        let first = sync_once(
            &run.ledger(),
            &mut [SelectedFile::codex(run.input(FILE, "live"), |_| {
                Some(evidence(PayloadField::Usage, "demo-a"))
            })],
        );
        let old = run.ledger().get("codex", "demo-a").unwrap().unwrap();
        let checkpoint = (line(1).len() + line(4).len()) as u64;
        run.append(FILE, &format!("{}{changed}", line(5)));
        let rejected = sync_once(
            &run.ledger(),
            &mut [SelectedFile::codex(run.input(FILE, "live"), |at| {
                Some(evidence(
                    PayloadField::Usage,
                    if at == checkpoint { "demo-b" } else { "demo-a" },
                ))
            })],
        );
        assert_eq!(
            rejected.codex.files[0].outcome,
            Outcome::Failed(Failure::BatchRejected)
        );
        assert_eq!(rejected.codex.effects(), Effects::default());
        assert_eq!(rejected.codex.last_success_ms, first.codex.last_success_ms);
        let db = run.ledger();
        assert_eq!(db.cursor("codex", "live").unwrap(), checkpoint);
        assert_eq!(db.get("codex", "demo-a").unwrap(), Some(old));
        assert!(db.get("codex", "demo-b").unwrap().is_none());
        assert_eq!(db.historical_revision().unwrap(), 0);
    }
}

#[test]
fn a_weaker_receipt_cannot_erase_fields_or_invent_input_semantics_when_it_arrives_first() {
    for receipt_first in [true, false] {
        let run = Run::new();
        run.append(FILE, line(1));
        let weak = || {
            Binding::Payload(PayloadEvidence {
                field: PayloadField::TokenUsage,
                thread: "demo-thread".into(),
                response: "demo-a".into(),
                turn: None,
                input_is_total: false,
                timestamp_is_completion: false,
            })
        };
        let first = if receipt_first { line(3) } else { line(4) };
        let last = if receipt_first { line(4) } else { line(3) };
        run.append(FILE, first);
        let split = (line(1).len() + first.len()) as u64;
        let mut files = [SelectedFile::codex(run.input(FILE, "live"), |at| {
            Some(if (at < split) == receipt_first {
                weak()
            } else {
                evidence(PayloadField::Usage, "demo-a")
            })
        })];
        assert_eq!(
            sync_once(&run.ledger(), &mut files)
                .codex
                .effects()
                .inserted,
            1
        );
        let early = run.ledger().get("codex", "demo-a").unwrap().unwrap();
        if receipt_first {
            assert_eq!(
                early.tokens,
                Tokens {
                    output: Some(10),
                    cache_read: Some(16),
                    ..Default::default()
                }
            );
            assert!(early.raw_model.is_none() && early.occurred_at_ms.is_none());
        }
        run.append(FILE, last);
        let next = sync_once(&run.ledger(), &mut files);
        assert_eq!(next.codex.status(), Status::ReadThrough);
        assert_eq!(
            next.codex.effects(),
            Effects {
                corrected: u128::from(receipt_first),
                ..Default::default()
            }
        );
        let settled = run.ledger().get("codex", "demo-a").unwrap().unwrap();
        assert_eq!(settled.first_ingest_seq, early.first_ingest_seq);
        assert_eq!(settled.tokens.known_total().unwrap(), (50, true));
        assert_eq!(settled.raw_model.as_deref(), Some("synthetic-meters"));
        assert_eq!(settled.occurred_at_ms, Some(1_735_689_603_000));
    }
}

#[test]
fn a_count_cannot_disagree_with_the_attested_response_or_its_thread() {
    use agent_usage_monitor::sync::{Failure, Outcome};
    for contradiction in [
        "\"response_id\":\"demo-b\"",
        "\"thread_id\":\"unrelated\"",
        "\"session_id\":\"unrelated\"",
    ] {
        let run = Run::new();
        let count_line = line(2).replace("\"info\":", &format!("{contradiction},\"info\":"));
        run.append(FILE, &[line(1), &count_line, line(4)].concat());
        let report = sync_once(
            &run.ledger(),
            &mut [SelectedFile::codex(run.input(FILE, "checked"), |at| {
                Some(if at == line(1).len() as u64 {
                    count()
                } else {
                    evidence(PayloadField::Usage, "demo-a")
                })
            })],
        );
        assert_eq!(
            report.codex.files[0].outcome,
            Outcome::Failed(Failure::RecordRejected {
                offset: line(1).len() as u64
            })
        );
        assert_eq!(report.codex.confirmed_lines(), 0);
        assert_eq!(run.ledger().cursor("codex", "checked").unwrap(), 0);
        assert!(
            run.ledger()
                .baseline("codex", "checkpoint-a")
                .unwrap()
                .is_none()
        );
    }
}
