#![cfg(unix)]

#[path = "codex_file_replay/meters.rs"]
mod meters;

use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    codex::{Binding, Input, Last, replay_file},
    ledger::Ledger,
    pricing::Tokens,
};
use serde_json::Value;

const PAIR: &str = include_str!("fixtures/codex/cases/paired-response.jsonl");
const SCENARIO: &str = include_str!("fixtures/codex/scenario.json");

struct Run(PathBuf);

impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let path = base.join(format!(
                "codex-file-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create isolated replay: {e}"),
            }
        }
    }

    fn ledger(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }

    fn append(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    fn input<'a>(&'a self, file: &'a str, stream: &'a str) -> Input<'a> {
        Input {
            root: &self.0,
            relative_jsonl: Path::new(file),
            stream,
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn scenario() -> Value {
    serde_json::from_str(SCENARIO).unwrap()
}

fn line_offset(content: &str, at: &Value) -> u64 {
    let line = usize::try_from(at["line"].as_u64().unwrap()).unwrap();
    content
        .split_inclusive('\n')
        .take(line - 1)
        .map(|s| s.len() as u64)
        .sum()
}

#[test]
fn same_call_and_equal_but_independent_responses_survive_incremental_file_restarts() {
    let run = Run::new();
    let lines: Vec<_> = PAIR.split_inclusive('\n').collect();
    let scenario = scenario();
    let case = &scenario["cases"]["pairedResponse"];
    let same = &case["sameCall"];
    let file = same["response"]["file"].as_str().unwrap();
    let a_at = line_offset(PAIR, &same["response"]);
    let pair_at = line_offset(PAIR, &same["tokenCount"]);
    let b_at = line_offset(PAIR, &case["independentResponse"]);
    let pair_key = same["tokenCount"]["key"].as_str().unwrap();
    run.append(file, &lines[..2].concat());
    let (start, end) = lines[2].split_at(10);
    run.append(file, start);
    let first = replay_file(&run.ledger(), run.input(file, "live"), |offset| {
        assert_eq!(
            offset, a_at,
            "request evidence only for complete metering records"
        );
        Some(Binding::Response)
    })
    .unwrap();
    assert!(first.partial_tail);
    assert_eq!(
        (first.from, first.through, first.complete_lines),
        (0, pair_at, 2)
    );
    let a_key = "resp_synthetic_pair_a";
    let b_key = "resp_synthetic_pair_b";
    let (seq, response) = {
        let ledger = run.ledger();
        let a = ledger.get("codex", a_key).unwrap().unwrap();
        assert!(ledger.get("codex", b_key).unwrap().is_none());
        assert_eq!(ledger.cursor("codex", "live").unwrap(), pair_at);
        (a.first_ingest_seq, a.response.unwrap())
    };
    run.append(file, end);
    run.append(file, lines[3]);
    let bind = |at| match at {
        n if n == pair_at => Some(Binding::Count {
            last: Some(Last::Paired {
                key: pair_key.into(),
                response: response.clone(),
            }),
            total: None,
        }),
        n if n == a_at || n == b_at => Some(Binding::Response),
        _ => panic!("unexpected evidence request"),
    };
    let second = replay_file(&run.ledger(), run.input(file, "live"), bind).unwrap();
    assert_eq!(
        (second.from, second.through, second.complete_lines),
        (pair_at, PAIR.len() as u64, 2)
    );
    assert!(!second.partial_tail);
    let both = || run.ledger().events_between(i64::MIN, i64::MAX).unwrap();
    let rows = both();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].first_ingest_seq, seq);
    for (row, key) in rows.iter().zip([a_key, b_key]) {
        assert_eq!(row.key, key);
        assert_eq!(row.session.as_deref(), Some("synthetic-pair-thread"));
        assert_eq!(row.response.as_deref(), Some(key));
        assert_eq!(row.raw_model.as_deref(), Some("synthetic-codex"));
        assert_eq!(row.occurred_at_ms, Some(946_857_601_000));
        assert_eq!(
            row.tokens,
            Tokens {
                total_input: Some(34),
                cache_read: Some(0),
                output: Some(12),
                ..Tokens::default()
            }
        );
        assert!(row.charge.is_none());
    }
    assert!(run.ledger().get("codex", pair_key).unwrap().is_none());
    assert_eq!(
        replay_file(&run.ledger(), run.input(file, "live"), |_| panic!(
            "committed prefix"
        ))
        .unwrap()
        .complete_lines,
        0
    );
    replay_file(&run.ledger(), run.input(file, "full-rescan"), bind).unwrap();
    assert_eq!(both(), rows);
    assert_eq!(run.ledger().historical_revision().unwrap(), 0);
}

const PARENT: &str = include_str!("fixtures/codex/sessions/2000/01/02/rollout-parent.jsonl");
const CHILD: &str = include_str!("fixtures/codex/sessions/2000/01/02/rollout-child.jsonl");
const ARCHIVE: &str = include_str!("fixtures/codex/archived_sessions/rollout-child.jsonl");

#[test]
fn child_waits_for_both_fork_boundaries_and_parent_usage_then_archiving_adds_nothing() {
    use agent_usage_monitor::codex::{Continuity, Total};
    let run = Run::new();
    let scenario = scenario();
    let evidence = &scenario["evidence"];
    let fork = &evidence["fork"];
    let parent_file = fork["parentBoundary"]["file"].as_str().unwrap();
    let child_file = evidence["archiveCopy"]["original"].as_str().unwrap();
    let archive_file = evidence["archiveCopy"]["copy"].as_str().unwrap();
    let child_bind = |at| {
        Some(if at == line_offset(CHILD, &fork["childCurrentUsage"]) {
            Binding::Count {
                last: None,
                total: Some(Total::Interval {
                    key: "child-after-fork".into(),
                    baseline: "fork-total".into(),
                    continuity: Continuity::Boundaries {
                        parent: "parent-boundary".into(),
                        child: "replayed-boundary".into(),
                    },
                    covered_responses: Some(vec![]),
                }),
            }
        } else {
            assert_eq!(at, line_offset(CHILD, &fork["childReplayedBoundary"]));
            Binding::Boundary {
                key: "replayed-boundary".into(),
            }
        })
    };
    let parent_bind = |at| {
        Some(
            if at == line_offset(PARENT, &evidence["parentNativeUsage"]) {
                Binding::Count {
                    last: Some(Last::Independent {
                        key: "parent-output".into(),
                    }),
                    total: Some(Total::Checkpoint {
                        key: "fork-total".into(),
                    }),
                }
            } else {
                assert_eq!(at, line_offset(PARENT, &fork["parentBoundary"]));
                Binding::Boundary {
                    key: "parent-boundary".into(),
                }
            },
        )
    };
    run.append(child_file, CHILD);
    replay_file(&run.ledger(), run.input(child_file, "child"), child_bind).unwrap();
    fs::remove_file(run.0.join(child_file)).unwrap(); // retry cannot rely on reopening the child
    let pending = || run.ledger().pending("codex", "child-after-fork").unwrap();
    assert_eq!(pending().unwrap().cumulative_output, 120);
    assert_eq!(
        run.ledger().cursor("codex", "child").unwrap(),
        CHILD.len() as u64
    );
    assert!(
        run.ledger()
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .is_empty()
    );
    let end = line_offset(PARENT, &fork["parentBoundary"]) as usize;
    run.append(parent_file, &PARENT[..end]);
    replay_file(&run.ledger(), run.input(parent_file, "parent"), parent_bind).unwrap();
    assert_eq!(
        run.ledger().baseline("codex", "fork-total").unwrap(),
        Some(100)
    );
    assert_eq!(
        pending().unwrap().dependency_key,
        "parent-boundary",
        "a matching cumulative alone is not proof of the fork"
    );
    assert!(
        run.ledger()
            .get("codex", "child-after-fork")
            .unwrap()
            .is_none()
    );
    run.append(parent_file, &PARENT[end..]);
    replay_file(&run.ledger(), run.input(parent_file, "parent"), parent_bind).unwrap();
    assert!(pending().is_none());
    let rows = || run.ledger().events_between(i64::MIN, i64::MAX).unwrap();
    let settled = rows();
    assert_eq!(settled.len(), 2);
    for (row, (key, output, time, session)) in settled.iter().zip([
        (
            "child-after-fork",
            20,
            946_771_204_000,
            "00000000-0000-4000-8000-000000000002",
        ),
        (
            "parent-output",
            100,
            946_771_201_000,
            "00000000-0000-4000-8000-000000000001",
        ),
    ]) {
        assert_eq!(row.key, key);
        assert_eq!(row.session.as_deref(), Some(session));
        assert_eq!(row.occurred_at_ms, Some(time));
        assert!(row.response.is_none());
        assert_eq!(
            row.tokens,
            Tokens {
                output: Some(output),
                ..Tokens::default()
            }
        );
    }
    run.append(archive_file, ARCHIVE);
    replay_file(
        &run.ledger(),
        run.input(archive_file, "archived"),
        child_bind,
    )
    .unwrap();
    replay_file(
        &run.ledger(),
        run.input(parent_file, "parent-rescan"),
        parent_bind,
    )
    .unwrap();
    assert_eq!(rows(), settled);
    assert!(pending().is_none());
    assert_eq!(run.ledger().historical_revision().unwrap(), 0);
}

#[test]
fn new_overlap_proof_releases_only_the_thread_remainder_and_rollback_stays_pending() {
    use agent_usage_monitor::codex::{Continuity, Total};
    const MIXED: &str = include_str!("fixtures/codex/cases/mixed-coverage.jsonl");
    let run = Run::new();
    let scenario = scenario();
    let case = &scenario["cases"]["mixedCoverage"];
    let span = &case["proven"];
    let file = span["to"]["file"].as_str().unwrap();
    let start = &span["from"];
    let end = &span["to"];
    let rollback = &case["rollback"]["to"];
    let emit = |at: u64, coverage: Option<Vec<String>>| -> Option<Binding> {
        if at == line_offset(MIXED, &case["response"]) {
            return Some(Binding::Response);
        }
        let total = if at == line_offset(MIXED, start) {
            Total::Checkpoint {
                key: start["key"].as_str()?.into(),
            }
        } else if at == line_offset(MIXED, end) {
            Total::Interval {
                key: end["key"].as_str()?.into(),
                baseline: start["key"].as_str()?.into(),
                continuity: Continuity::SameThread,
                covered_responses: coverage,
            }
        } else {
            assert_eq!(at, line_offset(MIXED, rollback));
            Total::Interval {
                key: rollback["key"].as_str()?.into(),
                baseline: case["rollback"]["from"]["key"].as_str()?.into(),
                continuity: Continuity::SameThread,
                covered_responses: Some(vec![]),
            }
        };
        Some(Binding::Count {
            last: None,
            total: Some(total),
        })
    };
    assert!(case["unproven"]["coveredResponses"].is_null());
    run.append(file, MIXED);
    replay_file(&run.ledger(), run.input(file, "unproven"), |at| {
        emit(at, None)
    })
    .unwrap();
    let ledger = run.ledger();
    assert_eq!(
        ledger
            .pending("codex", "overlap-remainder")
            .unwrap()
            .unwrap()
            .dependency_key,
        "unproven_overlap"
    );
    assert_eq!(
        ledger
            .pending("codex", "overlap-rollback")
            .unwrap()
            .unwrap()
            .dependency_key,
        "counter_rollback"
    );
    let initial = ledger.events_between(i64::MIN, i64::MAX).unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].tokens.output, Some(10));
    drop(ledger);
    let covered: Vec<String> = span["coveredResponses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|reference| {
            let text = &MIXED[line_offset(MIXED, reference) as usize..]
                .lines()
                .next()
                .unwrap();
            serde_json::from_str::<Value>(text).unwrap()["response"]["id"]
                .as_str()
                .unwrap()
                .into()
        })
        .collect();
    replay_file(&run.ledger(), run.input(file, "refined"), |at| {
        emit(at, Some(covered.clone()))
    })
    .unwrap();
    let rows = run.ledger().events_between(i64::MIN, i64::MAX).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1], initial[0]);
    assert_eq!(rows[0].key, "overlap-remainder");
    assert_eq!(rows[0].response, None);
    assert_eq!(
        rows[0].tokens,
        Tokens {
            output: Some(20),
            ..Tokens::default()
        }
    );
    assert!(
        run.ledger()
            .pending("codex", "overlap-remainder")
            .unwrap()
            .is_none()
    );
    replay_file(&run.ledger(), run.input(file, "old-proof-again"), |at| {
        emit(at, None)
    })
    .unwrap();
    assert_eq!(
        run.ledger().events_between(i64::MIN, i64::MAX).unwrap(),
        rows
    );
    assert!(
        run.ledger()
            .pending("codex", "overlap-rollback")
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_damaged_complete_line_breaks_only_cumulative_continuity_not_independent_responses() {
    use agent_usage_monitor::codex::{Continuity, Total};
    const MIXED: &str = include_str!("fixtures/codex/cases/mixed-coverage.jsonl");
    let run = Run::new();
    let lines: Vec<_> = MIXED.split_inclusive('\n').collect();
    let file = "rollout-gap.jsonl";
    run.append(file, &lines[..2].concat());
    replay_file(&run.ledger(), run.input(file, "gap"), |_| {
        Some(Binding::Count {
            last: None,
            total: Some(Total::Checkpoint {
                key: "before-gap".into(),
            }),
        })
    })
    .unwrap();
    let from = run.ledger().cursor("codex", "gap").unwrap();
    // A complete bad record and one complete over-limit record, in a batch of their own.
    let bad = format!("not-json\n{}\n", "x".repeat(256 * 1024 + 1));
    run.append(file, &bad);
    let gaps = replay_file(&run.ledger(), run.input(file, "gap"), |_| {
        panic!("damaged line cannot attest anything")
    })
    .unwrap();
    assert_eq!(
        (gaps.from, gaps.through, gaps.complete_lines),
        (from, from + bad.len() as u64, 2)
    );
    assert_eq!(run.ledger().codex_gap_count("gap").unwrap(), 2);
    run.append(file, &lines[2..4].concat());
    replay_file(&run.ledger(), run.input(file, "gap"), |at| {
        Some(if at == gaps.through {
            Binding::Response
        } else {
            Binding::Count {
                last: None,
                total: Some(Total::Interval {
                    key: "after-gap".into(),
                    baseline: "before-gap".into(),
                    continuity: Continuity::SameThread,
                    covered_responses: Some(vec!["resp_synthetic_overlap_a".into()]),
                }),
            }
        })
    })
    .unwrap();
    let ledger = run.ledger();
    assert_eq!(
        ledger
            .pending("codex", "after-gap")
            .unwrap()
            .unwrap()
            .dependency_key,
        "coverage_gap"
    );
    assert_eq!(ledger.baseline("codex", "after-gap").unwrap(), Some(130));
    let rows = ledger.events_between(i64::MIN, i64::MAX).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tokens.output, Some(10));
}

#[test]
fn independent_child_suffix_books_even_when_only_its_head_needs_a_late_parent() {
    use agent_usage_monitor::codex::{Continuity, Total};
    const C: &str = include_str!("fixtures/codex/cases/suffix-child.jsonl");
    const P: &str = include_str!("fixtures/codex/cases/suffix-parent.jsonl");
    let run = Run::new();
    let scenario = scenario();
    let case = &scenario["cases"]["lateIndependentSuffix"];
    let head = &case["forkHead"];
    let tail = &case["independentTail"];
    let child = head["to"]["file"].as_str().unwrap();
    let parent = head["from"]["file"].as_str().unwrap();
    run.append(child, C);
    replay_file(&run.ledger(), run.input(child, "suffix-child"), |at| {
        let (span, continuity) = if at == line_offset(C, &head["to"]) {
            (
                head,
                Continuity::AttestedFork {
                    parent_thread: "synthetic-suffix-parent".into(),
                },
            )
        } else {
            assert_eq!(at, line_offset(C, &tail["to"]));
            (tail, Continuity::SameThread)
        };
        assert!(span["coveredResponses"].as_array().unwrap().is_empty());
        Some(Binding::Count {
            last: None,
            total: Some(Total::Interval {
                key: span["to"]["key"].as_str()?.into(),
                baseline: span["from"]["key"].as_str()?.into(),
                continuity,
                covered_responses: Some(vec![]),
            }),
        })
    })
    .unwrap();
    fs::remove_file(run.0.join(child)).unwrap();
    let rows = || run.ledger().events_between(i64::MIN, i64::MAX).unwrap();
    let early = rows();
    assert_eq!(early.len(), 1);
    assert_eq!(early[0].tokens.output, Some(20));
    assert_eq!(
        run.ledger()
            .pending("codex", "suffix-child-head")
            .unwrap()
            .unwrap()
            .dependency_key,
        "suffix-parent-fork"
    );
    run.append(parent, P);
    replay_file(&run.ledger(), run.input(parent, "suffix-parent"), |at| {
        assert_eq!(at, line_offset(P, &case["parentUsage"]));
        Some(Binding::Count {
            last: Some(Last::Independent {
                key: case["parentUsage"]["key"].as_str()?.into(),
            }),
            total: Some(Total::Checkpoint {
                key: head["from"]["key"].as_str()?.into(),
            }),
        })
    })
    .unwrap();
    let final_rows = rows();
    assert_eq!(final_rows.len(), 3);
    assert_eq!(final_rows[0], early[0]);
    assert_eq!(
        final_rows
            .iter()
            .map(|r| (r.key.as_str(), r.tokens.output))
            .collect::<Vec<_>>(),
        [
            ("suffix-child-tail", Some(20)),
            ("suffix-child-head", Some(10)),
            ("suffix-parent-output", Some(100))
        ]
    );
    assert!(
        run.ledger()
            .pending("codex", "suffix-child-head")
            .unwrap()
            .is_none()
    );
}

#[test]
fn an_inflight_scan_cannot_commit_over_a_winner_or_over_rewritten_input() {
    use agent_usage_monitor::{kimi::SyncError, ledger::Error};
    let run = Run::new();
    let file = "rollout-race.jsonl";
    let prefix: String = PAIR.split_inclusive('\n').take(2).collect();
    run.append(file, &prefix);
    let loser = replay_file(&run.ledger(), run.input(file, "slow"), |_| {
        replay_file(&run.ledger(), run.input(file, "fast"), |_| {
            Some(Binding::Response)
        })
        .unwrap();
        Some(Binding::Response)
    });
    assert!(matches!(
        loser,
        Err(SyncError::Ledger(Error::SourceRevisionConflict { .. }))
    ));
    let rows = || run.ledger().events_between(i64::MIN, i64::MAX).unwrap();
    let first = rows();
    assert_eq!(first.len(), 1);
    assert_eq!(run.ledger().cursor("codex", "slow").unwrap(), 0);
    replay_file(&run.ledger(), run.input(file, "slow"), |_| {
        Some(Binding::Response)
    })
    .unwrap();
    assert_eq!(rows(), first);
    let position = prefix.len() as u64;
    fs::write(
        run.0.join(file),
        prefix.replace("resp_synthetic_pair_a", "resp_synthetic_pair_b"),
    )
    .unwrap();
    assert!(
        matches!(replay_file(&run.ledger(),run.input(file,"slow"),|_| panic!("changed prefix")), Err(SyncError::Input(e)) if e.kind()==ErrorKind::InvalidData)
    );
    assert_eq!(run.ledger().cursor("codex", "slow").unwrap(), position);
    fs::write(run.0.join(file), &prefix[..10]).unwrap();
    assert!(
        matches!(replay_file(&run.ledger(),run.input(file,"slow"),|_| panic!("truncated")), Err(SyncError::Input(e)) if e.kind()==ErrorKind::InvalidData)
    );
    assert_eq!(rows(), first);
}

#[test]
fn an_incompatible_existing_event_rolls_back_the_entire_file_batch() {
    use agent_usage_monitor::ledger::{Batch, Candidate};
    let run = Run::new();
    let conflicting = Candidate {
        key: "resp_synthetic_pair_b".into(),
        revision: 9,
        occurred_at_ms: Some(1),
        tokens: Tokens {
            output: Some(500),
            ..Tokens::default()
        },
        ..Candidate::default()
    };
    let file = "rollout-conflict.jsonl";
    run.ledger()
        .commit(Batch {
            source: "codex",
            stream: "older-import",
            from: 0,
            through: 1,
            events: &[conflicting],
            states: &[],
        })
        .unwrap();
    let original = run
        .ledger()
        .get("codex", "resp_synthetic_pair_b")
        .unwrap()
        .unwrap();
    let lines: Vec<_> = PAIR.split_inclusive('\n').collect();
    run.append(file, &[lines[0], lines[1], lines[3]].concat());
    let revision = run.ledger().source_revision("codex").unwrap();
    assert!(
        replay_file(&run.ledger(), run.input(file, "conflict"), |_| Some(
            Binding::Response
        ))
        .is_err()
    );
    let ledger = run.ledger();
    assert_eq!(
        ledger
            .get("codex", "resp_synthetic_pair_b")
            .unwrap()
            .unwrap(),
        original
    );
    assert!(
        ledger
            .get("codex", "resp_synthetic_pair_a")
            .unwrap()
            .is_none()
    );
    assert_eq!(ledger.cursor("codex", "conflict").unwrap(), 0);
    assert_eq!(ledger.source_revision("codex").unwrap(), revision);
}
