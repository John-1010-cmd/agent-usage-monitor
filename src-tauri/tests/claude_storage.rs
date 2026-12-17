#![cfg(unix)]

use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    catalog::{Catalog, CatalogEntry, Layer, Rule},
    claude::{Evidence, Input, Stage, Stamp, SyncError, replay_file},
    ledger::{Error, Ledger},
    pricing::Tokens,
};
use serde_json::Value;

const SOURCE: &str = "claude";
const MERGE: &str = "msg_fixture_merge";
const INDEPENDENT: &str = "msg_fixture_independent";
const SCENARIO: &str = include_str!("fixtures/claude/scenario.json");
const PARTIAL: &str = include_str!("fixtures/claude/partial.jsonl");
const SNAPSHOTS: &str = include_str!("fixtures/claude/snapshots.jsonl");
const LATE: &str = include_str!("fixtures/claude/late-evidence.jsonl");

fn fixture_line(bytes: &'static str, line: usize) -> &'static str {
    bytes.split_inclusive('\n').nth(line - 1).unwrap()
}

fn snapshot(stamp: Stamp) -> Option<Evidence> {
    Some(Evidence::Snapshot {
        stamp,
        association: None,
    })
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let dir = root.join(format!(
                "claude-storage-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {dir:?}: {error}"),
            }
        }
    }

    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }

    fn append(&self, file: &str, bytes: &str) -> u64 {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join(file))
            .unwrap();
        let offset = file.metadata().unwrap().len();
        file.write_all(bytes.as_bytes()).unwrap();
        offset
    }

    fn input<'a>(&'a self, file: &'a str, stream: &'a str) -> Input<'a> {
        Input {
            root: &self.0,
            relative_jsonl: Path::new(file),
            stream,
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            if std::thread::panicking() {
                eprintln!("remove {:?}: {error}", self.0);
            } else {
                panic!("remove {:?}: {error}", self.0);
            }
        }
    }
}

fn fixture_stamp(file: &str, line: u64) -> Stamp {
    let scenario: Value = serde_json::from_str(SCENARIO).unwrap();
    let evidence = scenario["evidence"]["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["file"] == file && item["line"] == line)
        .unwrap();
    Stamp {
        stage: match evidence["stage"].as_str().unwrap() {
            "partial" => Stage::Partial,
            "terminal" => Stage::Terminal,
            stage => panic!("unknown fixture stage: {stage}"),
        },
        revision: evidence["revision"].as_u64().unwrap(),
    }
}

#[test]
fn a_partial_snapshot_and_its_cursor_survive_reopen_with_output_unknown() {
    let dir = Scratch::new();
    assert_eq!(dir.append("partial.jsonl", PARTIAL), 0);
    {
        let ledger = dir.open();
        let progress = replay_file(&ledger, dir.input("partial.jsonl", "partial"), |offset| {
            assert_eq!(offset, 0);
            Some(Evidence::Snapshot {
                stamp: fixture_stamp("partial.jsonl", 1),
                association: None,
            })
        })
        .unwrap();
        assert_eq!((progress.from, progress.through), (0, PARTIAL.len() as u64));
        assert_eq!(progress.complete_lines, 1);
    }

    let ledger = dir.open();
    assert_eq!(
        ledger.cursor(SOURCE, "partial").unwrap(),
        PARTIAL.len() as u64
    );
    let row = ledger.get(SOURCE, MERGE).unwrap().unwrap();
    assert_eq!(
        row.tokens,
        Tokens {
            new_input: Some(10),
            cache_read: Some(8),
            ..Tokens::default()
        }
    );
    assert_eq!(
        ledger.claude_stamp(MERGE).unwrap(),
        Some(Stamp {
            stage: Stage::Partial,
            revision: 2
        })
    );
}

#[test]
fn a_terminal_output_does_not_block_late_evidence_for_other_fields() {
    let dir = Scratch::new();
    let terminal = fixture_line(SNAPSHOTS, 2);
    let older = fixture_line(SNAPSHOTS, 3);
    let terminal_stamp = fixture_stamp("snapshots.jsonl", 2);
    let input = || dir.input("snapshots.jsonl", "snapshots");
    dir.append("snapshots.jsonl", terminal);
    let first = {
        let ledger = dir.open();
        replay_file(&ledger, input(), |offset| {
            assert_eq!(offset, 0);
            snapshot(terminal_stamp)
        })
        .unwrap();
        let first = ledger.get(SOURCE, MERGE).unwrap().unwrap();
        assert_eq!(
            (first.tokens.cache_read, first.tokens.output),
            (None, Some(7))
        );
        first
    };

    let next = dir.append("snapshots.jsonl", older);
    assert_eq!(next, terminal.len() as u64);
    {
        let ledger = dir.open();
        replay_file(&ledger, input(), |offset| {
            assert_eq!(offset, next);
            snapshot(fixture_stamp("snapshots.jsonl", 3))
        })
        .unwrap();
    }
    {
        let ledger = dir.open();
        let filled = ledger.get(SOURCE, MERGE).unwrap().unwrap();
        assert_eq!(
            (filled.tokens.cache_read, filled.tokens.output),
            (Some(3), Some(7))
        );
        assert_eq!(ledger.claude_stamp(MERGE).unwrap(), Some(terminal_stamp));
        assert_eq!(filled.first_ingest_seq, first.first_ingest_seq);
        assert!(filled.revision > first.revision);
        assert_eq!(ledger.historical_revision().unwrap(), 1);
        assert_eq!(
            ledger.cursor(SOURCE, "snapshots").unwrap(),
            next + older.len() as u64
        );

        dir.append("partial.jsonl", PARTIAL);
        replay_file(&ledger, dir.input("partial.jsonl", "partial"), |_| {
            snapshot(fixture_stamp("partial.jsonl", 1))
        })
        .unwrap();
    }

    let ledger = dir.open();
    let merged = ledger.get(SOURCE, MERGE).unwrap().unwrap();
    assert_eq!(merged.first_ingest_seq, first.first_ingest_seq);
    assert_eq!(ledger.claude_stamp(MERGE).unwrap(), Some(terminal_stamp));
    assert_eq!(
        merged.tokens,
        Tokens {
            new_input: Some(10),
            cache_read: Some(8),
            output: Some(7),
            ..Tokens::default()
        }
    );
}

fn fixture_association() -> String {
    let scenario: Value = serde_json::from_str(SCENARIO).unwrap();
    let evidence = &scenario["evidence"]["associations"][0];
    assert_eq!(evidence["fragment"]["file"], "snapshots.jsonl");
    assert_eq!(evidence["fragment"]["line"], 1);
    assert_eq!(evidence["proof"]["file"], "late-evidence.jsonl");
    assert_eq!(evidence["proof"]["line"], 1);
    evidence["id"].as_str().unwrap().into()
}

#[test]
fn a_pending_fragment_waits_across_reopen_for_proof_in_another_file() {
    let dir = Scratch::new();
    let fragment = fixture_line(SNAPSHOTS, 1);
    let proof = fixture_line(LATE, 1);
    let fragment_stamp = fixture_stamp("snapshots.jsonl", 1);
    dir.append("snapshots.jsonl", fragment);
    {
        let ledger = dir.open();
        replay_file(
            &ledger,
            dir.input("snapshots.jsonl", "snapshots"),
            |offset| {
                assert_eq!(offset, 0);
                Some(Evidence::Snapshot {
                    stamp: fragment_stamp,
                    association: Some(fixture_association()),
                })
            },
        )
        .unwrap();
    }
    {
        let ledger = dir.open();
        assert_eq!(
            ledger.cursor(SOURCE, "snapshots").unwrap(),
            fragment.len() as u64
        );
        assert_eq!(ledger.claude_pending_count().unwrap(), 1);
        assert!(ledger.get(SOURCE, INDEPENDENT).unwrap().is_none());
        assert_eq!(ledger.claude_stamp(INDEPENDENT).unwrap(), None);
        dir.append("late-evidence.jsonl", proof);
        replay_file(
            &ledger,
            dir.input("late-evidence.jsonl", "late"),
            |offset| {
                assert_eq!(offset, 0);
                Some(Evidence::Proof {
                    association: fixture_association(),
                })
            },
        )
        .unwrap();
    }
    let ledger = dir.open();
    assert_eq!(ledger.cursor(SOURCE, "late").unwrap(), proof.len() as u64);
    assert_eq!(
        ledger.cursor(SOURCE, "snapshots").unwrap(),
        fragment.len() as u64
    );
    assert_eq!(ledger.claude_pending_count().unwrap(), 0);
    assert_eq!(
        ledger.claude_stamp(INDEPENDENT).unwrap(),
        Some(fragment_stamp)
    );
    assert_eq!(
        ledger.get(SOURCE, INDEPENDENT).unwrap().unwrap().tokens,
        Tokens {
            new_input: Some(10),
            cache_read: Some(8),
            output: Some(7),
            ..Tokens::default()
        }
    );
}

#[test]
fn a_proof_read_first_binds_only_its_own_association_after_reopen() {
    let dir = Scratch::new();
    let proof = fixture_line(LATE, 1);
    let piece = fixture_line(SNAPSHOTS, 1);
    let stamp = fixture_stamp("snapshots.jsonl", 1);
    let proof_evidence = |_| {
        Some(Evidence::Proof {
            association: fixture_association(),
        })
    };
    let fragment_evidence = |_| {
        Some(Evidence::Snapshot {
            stamp,
            association: Some(fixture_association()),
        })
    };
    dir.append("late-evidence.jsonl", proof);
    replay_file(
        &dir.open(),
        dir.input("late-evidence.jsonl", "late"),
        proof_evidence,
    )
    .unwrap();
    {
        let ledger = dir.open();
        assert!(ledger.get(SOURCE, INDEPENDENT).unwrap().is_none());
        assert_eq!(ledger.claude_pending_count().unwrap(), 0);
        assert_eq!(ledger.cursor(SOURCE, "late").unwrap(), proof.len() as u64);

        // Exact same requestId in a distinct evidence scope is not a binding.
        dir.append("other.jsonl", piece);
        replay_file(&ledger, dir.input("other.jsonl", "other"), |_| {
            Some(Evidence::Snapshot {
                stamp,
                association: Some("other-association".into()),
            })
        })
        .unwrap();
        assert!(ledger.get(SOURCE, INDEPENDENT).unwrap().is_none());
        assert_eq!(ledger.claude_pending_count().unwrap(), 1);
    }

    dir.append("snapshots.jsonl", piece);
    replay_file(
        &dir.open(),
        dir.input("snapshots.jsonl", "snapshots"),
        fragment_evidence,
    )
    .unwrap();
    let row = {
        let ledger = dir.open();
        let row = ledger.get(SOURCE, INDEPENDENT).unwrap().unwrap();
        assert_eq!(row.tokens.output, Some(7));
        assert_eq!(ledger.claude_pending_count().unwrap(), 1);
        assert_eq!(ledger.historical_revision().unwrap(), 0);
        row
    };

    {
        let ledger = dir.open();
        replay_file(
            &ledger,
            dir.input("late-evidence.jsonl", "late-rescan"),
            proof_evidence,
        )
        .unwrap();
        replay_file(
            &ledger,
            dir.input("snapshots.jsonl", "snapshots-rescan"),
            fragment_evidence,
        )
        .unwrap();
    }
    let ledger = dir.open();
    assert_eq!(ledger.get(SOURCE, INDEPENDENT).unwrap(), Some(row));
    assert_eq!(ledger.claude_stamp(INDEPENDENT).unwrap(), Some(stamp));
    assert_eq!(ledger.claude_pending_count().unwrap(), 1);
    assert_eq!(ledger.historical_revision().unwrap(), 0);
}

#[test]
fn conflicting_field_evidence_rolls_back_the_batch_including_pending_usage() {
    let dir = Scratch::new();
    let terminal = fixture_line(SNAPSHOTS, 2);
    let pending = fixture_line(SNAPSHOTS, 1);
    let older = fixture_line(SNAPSHOTS, 3);
    let stamp = fixture_stamp("snapshots.jsonl", 2);
    let input = || dir.input("snapshots.jsonl", "snapshots");
    dir.append("snapshots.jsonl", terminal);
    let (before, revision) = {
        let ledger = dir.open();
        replay_file(&ledger, input(), |_| snapshot(stamp)).unwrap();
        (
            ledger.get(SOURCE, MERGE).unwrap().unwrap(),
            ledger.source_revision(SOURCE).unwrap(),
        )
    };
    let prefix = dir.append("snapshots.jsonl", pending);
    let different_value = dir.append("snapshots.jsonl", older);
    let evidence = |offset, newer| match offset {
        offset if offset == prefix => Some(Evidence::Snapshot {
            stamp: fixture_stamp("snapshots.jsonl", 1),
            association: Some(fixture_association()),
        }),
        offset if offset == different_value => snapshot(newer),
        _ => panic!("unexpected offset {offset}"),
    };
    {
        let ledger = dir.open();
        // The byte sequence reports output 2; this test intentionally attests the same
        // terminal stamp as the already committed 7, rather than the fixture's r1.
        let attempt = replay_file(&ledger, input(), |offset| evidence(offset, stamp));
        assert!(
            matches!(&attempt, Err(SyncError::Ledger(Error::ClaudeEvidenceConflict(reason))) if reason.contains("output")),
            "unexpected replay result: {attempt:?}"
        );
    }
    {
        let ledger = dir.open();
        assert_eq!(ledger.get(SOURCE, MERGE).unwrap().as_ref(), Some(&before));
        assert_eq!(ledger.claude_stamp(MERGE).unwrap(), Some(stamp));
        assert_eq!(ledger.claude_pending_count().unwrap(), 0);
        assert_eq!(ledger.cursor(SOURCE, "snapshots").unwrap(), prefix);
        assert_eq!(ledger.source_revision(SOURCE).unwrap(), revision);
        assert_eq!(ledger.historical_revision().unwrap(), 0);
        replay_file(&ledger, input(), |offset| {
            evidence(offset, fixture_stamp("snapshots.jsonl", 3))
        })
        .unwrap();
    }
    let ledger = dir.open();
    assert_eq!(ledger.claude_pending_count().unwrap(), 1);
    assert_eq!(
        ledger.cursor(SOURCE, "snapshots").unwrap(),
        different_value + older.len() as u64
    );
    let corrected = ledger.get(SOURCE, MERGE).unwrap().unwrap();
    assert_eq!(
        (corrected.tokens.cache_read, corrected.tokens.output),
        (Some(3), Some(7))
    );
    assert_eq!(corrected.first_ingest_seq, before.first_ingest_seq);
}

#[test]
fn a_stale_replay_cannot_acknowledge_bytes_after_another_stream_commits() {
    let dir = Scratch::new();
    dir.append("partial.jsonl", PARTIAL);
    let stamp = fixture_stamp("partial.jsonl", 1);
    let first = {
        let ledger = dir.open();
        let concurrent = dir.open();
        let attempt = replay_file(&ledger, dir.input("partial.jsonl", "stale"), |_| {
            replay_file(&concurrent, dir.input("partial.jsonl", "winner"), |_| {
                snapshot(stamp)
            })
            .unwrap();
            snapshot(stamp)
        });
        assert!(
            matches!(
                attempt,
                Err(SyncError::Ledger(Error::SourceRevisionConflict {
                    expected: 0,
                    actual: 1
                }))
            ),
            "unexpected replay result: {attempt:?}"
        );
        concurrent.get(SOURCE, MERGE).unwrap().unwrap()
    };
    {
        let ledger = dir.open();
        assert_eq!(ledger.cursor(SOURCE, "stale").unwrap(), 0);
        assert_eq!(
            ledger.cursor(SOURCE, "winner").unwrap(),
            PARTIAL.len() as u64
        );
        replay_file(&ledger, dir.input("partial.jsonl", "stale"), |_| {
            snapshot(stamp)
        })
        .unwrap();
    }
    let ledger = dir.open();
    assert_eq!(ledger.get(SOURCE, MERGE).unwrap(), Some(first));
    assert_eq!(
        ledger.cursor(SOURCE, "stale").unwrap(),
        PARTIAL.len() as u64
    );
    assert_eq!(ledger.historical_revision().unwrap(), 0);
}

#[test]
fn a_terminal_zero_uses_the_frozen_price_but_stronger_unchanged_evidence_does_not_revise_history() {
    const CACHE: &str = "msg_fixture_cache";
    let dir = Scratch::new();
    let zero = fixture_line(SNAPSHOTS, 4);
    let positive = zero.replace("\"output_tokens\":0", "\"output_tokens\":2");
    let terminal = fixture_stamp("snapshots.jsonl", 4);
    let partial = Stamp {
        stage: Stage::Partial,
        revision: u64::MAX,
    };
    let replay = |ledger: &Ledger, line: &str, stamp| {
        let at = dir.append("cache.jsonl", line);
        replay_file(ledger, dir.input("cache.jsonl", "cache"), |offset| {
            assert_eq!(offset, at);
            snapshot(stamp)
        })
        .unwrap();
    };
    let catalog = |version: &str, read, output, multiplier: &str| Catalog {
        version: version.into(),
        entries: vec![CatalogEntry {
            layer: Layer::Manual,
            source: SOURCE.into(),
            model: "fixture-model".into(),
            rule: Rule::Rates(["0", read, "0", output].map(str::to_owned)),
        }],
        multipliers: [(SOURCE.into(), multiplier.into())].into(),
        ..Catalog::default()
    };
    let original = {
        let ledger = dir.open();
        ledger
            .activate_catalog(&catalog("P1", "1", "10", "2"))
            .unwrap();
        replay(&ledger, &positive, partial);
        let row = ledger.get(SOURCE, CACHE).unwrap().unwrap();
        assert_eq!(row.tokens.output, Some(2));
        assert_eq!(row.charge.as_ref().unwrap().total, "0.000056");
        assert_eq!(ledger.claude_stamp(CACHE).unwrap(), Some(partial));
        row
    };
    {
        let ledger = dir.open();
        ledger
            .activate_catalog(&catalog("P2", "5", "40", "3"))
            .unwrap();
        replay(&ledger, zero, terminal);
    }
    let stronger = Stamp {
        stage: Stage::Terminal,
        revision: 42,
    };
    let corrected = {
        let ledger = dir.open();
        let row = ledger.get(SOURCE, CACHE).unwrap().unwrap();
        assert_eq!(row.tokens.output, Some(0));
        assert_eq!(row.charge.as_ref().unwrap().total, "0.000016");
        assert_eq!(row.price, original.price);
        assert_eq!(row.first_ingest_seq, original.first_ingest_seq);
        assert!(row.revision > original.revision);
        assert_eq!(ledger.claude_stamp(CACHE).unwrap(), Some(terminal));
        assert_eq!(ledger.historical_revision().unwrap(), 1);
        replay(&ledger, zero, stronger);
        row
    };
    let ledger = dir.open();
    assert_eq!(ledger.claude_stamp(CACHE).unwrap(), Some(stronger));
    assert_eq!(ledger.get(SOURCE, CACHE).unwrap(), Some(corrected));
    assert_eq!(ledger.historical_revision().unwrap(), 1);
}
