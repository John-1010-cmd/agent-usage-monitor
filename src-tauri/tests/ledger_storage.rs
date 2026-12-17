use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use agent_usage_monitor::ledger::{Batch, Candidate, Ledger};
use agent_usage_monitor::pricing::{Price, Tokens};

struct TestDb(PathBuf);

impl TestDb {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work/native");
        fs::create_dir_all(&scratch).unwrap();
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = scratch.join(format!("ledger-storage-{}-{id}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create isolated ledger directory: {error}"),
            }
        }
    }

    fn path(&self) -> PathBuf {
        self.0.join("usage.sqlite3")
    }

    fn open(&self) -> Ledger {
        Ledger::open(self.path()).unwrap()
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            if !std::thread::panicking() {
                panic!(
                    "remove isolated ledger directory {}: {error}",
                    self.0.display()
                );
            }
            eprintln!(
                "remove isolated ledger directory {}: {error}",
                self.0.display()
            );
        }
    }
}

#[test]
fn replay_deduplicates_by_source_and_key_not_equal_usage() {
    let file = TestDb::new();
    let first = Candidate {
        key: "response-1".into(),
        revision: 1,
        occurred_at_ms: Some(100),
        session: Some("session".into()),
        response: Some("response-1".into()),
        tokens: Tokens {
            new_input: Some(0),
            output: Some(17),
            ..Tokens::default()
        },
        ..Candidate::default()
    };
    let second = Candidate {
        key: "response-2".into(),
        response: Some("response-2".into()),
        ..first.clone()
    };
    let ledger = file.open();
    ledger
        .commit(Batch {
            source: "codex",
            stream: "active",
            from: 0,
            through: 2,
            events: &[first.clone(), second],
            states: &[],
        })
        .unwrap();
    let initially_booked = ledger.get("codex", "response-1").unwrap().unwrap();
    ledger
        .commit(Batch {
            source: "codex",
            stream: "archive",
            from: 0,
            through: 7,
            events: &[first.clone(), first.clone()],
            states: &[],
        })
        .unwrap();
    ledger
        .commit(Batch {
            source: "kimi",
            stream: "active",
            from: 0,
            through: 4,
            events: &[Candidate {
                tokens: Tokens {
                    output: Some(11),
                    ..first.tokens.clone()
                },
                ..first
            }],
            states: &[],
        })
        .unwrap();
    drop(ledger);

    let ledger = file.open();
    let first = ledger.get("codex", "response-1").unwrap().unwrap();
    let second = ledger.get("codex", "response-2").unwrap().unwrap();
    let other_source = ledger.get("kimi", "response-1").unwrap().unwrap();
    assert_eq!(first.first_ingest_seq, initially_booked.first_ingest_seq);
    assert_eq!(second.first_ingest_seq, first.first_ingest_seq + 1);
    assert_eq!(other_source.first_ingest_seq, second.first_ingest_seq + 1);
    assert_eq!(first.key, "response-1");
    assert_eq!(first.tokens, second.tokens);
    assert_eq!(first.tokens.new_input, Some(0));
    assert_eq!(first.tokens.cache_read, None);
    assert_eq!(first.tokens.output, Some(17));
    assert_eq!(other_source.tokens.output, Some(11));
    assert_eq!(first.response.as_deref(), Some("response-1"));
    assert_eq!(first.session.as_deref(), Some("session"));
    assert!(ledger.get("kimi", "response-2").unwrap().is_none());
    assert_eq!(ledger.cursor("codex", "active").unwrap(), 2);
    assert_eq!(ledger.cursor("codex", "archive").unwrap(), 7);
    assert_eq!(ledger.cursor("kimi", "active").unwrap(), 4);
    assert_eq!(ledger.cursor("kimi", "archive").unwrap(), 0);
}

fn quoted(version: &str, rates: [&str; 4], multiplier: &str) -> Price {
    Price {
        version: version.into(),
        price_key: "example-model".into(),
        rates: rates.map(String::from),
        multiplier: multiplier.into(),
    }
}

#[test]
fn priced_correction_reuses_the_original_rates_and_multiplier() {
    let file = TestDb::new();
    let original = quoted("old-list", ["2", "0.2", "2.5", "10"], "1.5");
    let revised_quote = quoted("new-list", ["9", "9", "9", "9"], "2");
    let initial = Candidate {
        key: "metered".into(),
        revision: 1,
        tokens: Tokens {
            total_input: Some(550),
            cache_read: Some(400),
            cache_write: Some(50),
            output: Some(20),
            ..Tokens::default()
        },
        price: Some(original.clone()),
        ..Candidate::default()
    };
    let ledger = file.open();
    ledger
        .commit(Batch {
            source: "codex",
            stream: "active",
            from: 0,
            through: 10,
            events: std::slice::from_ref(&initial),
            states: &[],
        })
        .unwrap();
    drop(ledger);
    let ledger = file.open();
    let booked = ledger.get("codex", "metered").unwrap().unwrap();
    assert_eq!(booked.tokens.new_input, Some(100));
    assert_eq!(booked.price.as_ref(), Some(&original));
    assert_eq!(booked.charge.as_ref().unwrap().total, "0.0009075");

    let corrected = Candidate {
        revision: 2,
        tokens: Tokens {
            output: Some(30),
            ..initial.tokens.clone()
        },
        price: Some(revised_quote),
        ..initial
    };
    for (from, through) in [(10, 11), (11, 11)] {
        ledger
            .commit(Batch {
                source: "codex",
                stream: "active",
                from,
                through,
                events: std::slice::from_ref(&corrected),
                states: &[],
            })
            .unwrap();
    }
    drop(ledger);

    let ledger = file.open();
    let row = ledger.get("codex", "metered").unwrap().unwrap();
    assert_eq!(row.revision, 2);
    assert_eq!(row.first_ingest_seq, booked.first_ingest_seq);
    assert_eq!(row.tokens.output, Some(30));
    assert_eq!(row.price, Some(original));
    let charge = row.charge.unwrap();
    assert_eq!(
        charge.components,
        ["0.0003", "0.00012", "0.0001875", "0.00045"]
    );
    assert_eq!(charge.total, "0.0010575");
}

#[test]
fn first_estimable_quote_freezes_even_when_charge_is_zero() {
    let file = TestDb::new();
    let no_cost = quoted("zero-list", ["0", "0", "0", "0"], "1");
    let incomplete = Candidate {
        key: "cached".into(),
        revision: 1,
        tokens: Tokens {
            new_input: Some(0),
            cache_read: Some(8),
            cache_write: Some(0),
            ..Tokens::default()
        },
        price: Some(quoted("unusable-list", ["2", "0.2", "2.5", "10"], "1")),
        ..Candidate::default()
    };
    let ledger = file.open();
    ledger
        .commit(Batch {
            source: "kimi",
            stream: "log",
            from: 0,
            through: 1,
            events: std::slice::from_ref(&incomplete),
            states: &[],
        })
        .unwrap();
    let row = ledger.get("kimi", "cached").unwrap().unwrap();
    assert_eq!(row.tokens.output, None);
    assert_eq!(row.price, None);
    assert_eq!(row.charge, None);
    let completed = Candidate {
        revision: 2,
        tokens: Tokens {
            output: Some(0),
            ..incomplete.tokens
        },
        price: None,
        ..incomplete
    };
    ledger
        .commit(Batch {
            source: "kimi",
            stream: "log",
            from: 1,
            through: 2,
            events: std::slice::from_ref(&completed),
            states: &[],
        })
        .unwrap();
    drop(ledger);

    let ledger = file.open();
    let unpriced = ledger.get("kimi", "cached").unwrap().unwrap();
    assert_eq!(unpriced.tokens.output, Some(0));
    assert_eq!(unpriced.tokens.cache_read, Some(8));
    assert_eq!(unpriced.charge, None);
    ledger
        .commit(Batch {
            source: "kimi",
            stream: "log",
            from: 2,
            through: 2,
            events: &[Candidate {
                price: Some(no_cost.clone()),
                ..completed
            }],
            states: &[],
        })
        .unwrap();
    drop(ledger);

    let ledger = file.open();
    let priced = ledger.get("kimi", "cached").unwrap().unwrap();
    assert_eq!(priced.first_ingest_seq, row.first_ingest_seq);
    assert_eq!(priced.revision, 2);
    assert_eq!(priced.price, Some(no_cost));
    assert_eq!(priced.charge.unwrap().total, "0");
}

#[test]
fn older_evidence_cannot_undo_a_snapshot_and_same_revision_conflicts_abort() {
    let file = TestDb::new();
    let authoritative = Candidate {
        key: "message".into(),
        revision: 2,
        tokens: Tokens {
            new_input: Some(10),
            output: Some(7),
            ..Tokens::default()
        },
        ..Candidate::default()
    };
    let ledger = file.open();
    ledger
        .commit(Batch {
            source: "claude",
            stream: "messages",
            from: 0,
            through: 1,
            events: std::slice::from_ref(&authoritative),
            states: &[],
        })
        .unwrap();
    ledger
        .commit(Batch {
            source: "claude",
            stream: "messages",
            from: 1,
            through: 2,
            events: &[Candidate {
                revision: 1,
                tokens: Tokens {
                    cache_read: Some(3),
                    output: Some(2),
                    ..Tokens::default()
                },
                ..authoritative.clone()
            }],
            states: &[],
        })
        .unwrap();

    let unrelated = Candidate {
        key: "another-message".into(),
        ..Candidate::default()
    };
    let conflict = Candidate {
        tokens: Tokens {
            output: Some(6),
            ..authoritative.tokens.clone()
        },
        ..authoritative.clone()
    };
    assert!(
        ledger
            .commit(Batch {
                source: "claude",
                stream: "messages",
                from: 2,
                through: 3,
                events: &[unrelated, conflict],
                states: &[],
            })
            .is_err()
    );
    drop(ledger);

    let ledger = file.open();
    let row = ledger.get("claude", "message").unwrap().unwrap();
    assert_eq!(row.revision, 2);
    assert_eq!(row.tokens, authoritative.tokens);
    assert!(ledger.get("claude", "another-message").unwrap().is_none());
    assert_eq!(ledger.cursor("claude", "messages").unwrap(), 2);
}

#[test]
fn stale_or_backward_cursor_cannot_skip_or_erase_work() {
    let file = TestDb::new();
    let first_reader = file.open();
    let competing_reader = file.open();
    let stale_position = competing_reader.cursor("kimi", "stream").unwrap();
    first_reader
        .commit(Batch {
            source: "kimi",
            stream: "stream",
            from: 0,
            through: 5,
            events: &[],
            states: &[],
        })
        .unwrap();
    let late = Candidate {
        key: "late".into(),
        ..Candidate::default()
    };
    for (from, through) in [(stale_position, 9), (5, 4), (7, 8)] {
        assert!(
            competing_reader
                .commit(Batch {
                    source: "kimi",
                    stream: "stream",
                    from,
                    through,
                    events: std::slice::from_ref(&late),
                    states: &[],
                })
                .is_err(),
            "accepted {from}..{through}"
        );
        assert!(first_reader.get("kimi", "late").unwrap().is_none());
        assert_eq!(first_reader.cursor("kimi", "stream").unwrap(), 5);
    }
    competing_reader
        .commit(Batch {
            source: "kimi",
            stream: "stream",
            from: 5,
            through: 9,
            events: std::slice::from_ref(&late),
            states: &[],
        })
        .unwrap();
    assert!(first_reader.get("kimi", "late").unwrap().is_some());
    assert_eq!(first_reader.cursor("kimi", "stream").unwrap(), 9);
}

#[test]
fn deferred_evidence_survives_reopen_and_resolves_at_the_same_position() {
    use agent_usage_monitor::ledger::{IngestChange, Pending};

    let file = TestDb::new();
    let ledger = file.open();
    let initial_revision = ledger.source_revision("codex").unwrap();
    ledger
        .commit(Batch {
            source: "codex",
            stream: "child",
            from: 0,
            through: 41,
            events: &[],
            states: &[
                IngestChange::ExpectSourceRevision(initial_revision),
                IngestChange::SetBaseline {
                    key: "child-end".into(),
                    cumulative_output: 120,
                },
                IngestChange::SetPending {
                    key: "child-suffix".into(),
                    cumulative_output: 120,
                    dependency_key: "parent-fork".into(),
                },
            ],
        })
        .unwrap();
    drop(ledger);

    let ledger = file.open();
    let revision = ledger.source_revision("codex").unwrap();
    assert!(revision > initial_revision);
    assert_eq!(ledger.cursor("codex", "child").unwrap(), 41);
    assert_eq!(ledger.baseline("codex", "child-end").unwrap(), Some(120));
    assert_eq!(
        ledger.pending("codex", "child-suffix").unwrap(),
        Some(Pending {
            cumulative_output: 120,
            dependency_key: "parent-fork".into(),
        })
    );
    assert_eq!(ledger.baseline("kimi", "child-end").unwrap(), None);
    assert_eq!(ledger.pending("kimi", "child-suffix").unwrap(), None);
    assert!(ledger.get("codex", "child-suffix").unwrap().is_none());
    ledger
        .commit(Batch {
            source: "codex",
            stream: "child",
            from: 41,
            through: 41,
            // The caller supplies an already normalized delta; the ledger does not infer it.
            events: &[Candidate {
                key: "child-suffix".into(),
                tokens: Tokens {
                    output: Some(20),
                    ..Tokens::default()
                },
                ..Candidate::default()
            }],
            states: &[
                IngestChange::ExpectSourceRevision(revision),
                IngestChange::SetBaseline {
                    key: "parent-fork".into(),
                    cumulative_output: 100,
                },
                IngestChange::RemovePending {
                    key: "child-suffix".into(),
                },
            ],
        })
        .unwrap();
    drop(ledger);

    let ledger = file.open();
    assert!(ledger.source_revision("codex").unwrap() > revision);
    assert_eq!(ledger.cursor("codex", "child").unwrap(), 41);
    assert_eq!(ledger.baseline("codex", "child-end").unwrap(), Some(120));
    assert_eq!(ledger.baseline("codex", "parent-fork").unwrap(), Some(100));
    assert_eq!(ledger.pending("codex", "child-suffix").unwrap(), None);
    let row = ledger.get("codex", "child-suffix").unwrap().unwrap();
    assert_eq!(row.tokens.output, Some(20));
}

#[test]
fn same_position_ingest_changes_require_a_current_source_revision() {
    use agent_usage_monitor::ledger::IngestChange;

    let file = TestDb::new();
    let first_reader = file.open();
    let competing_reader = file.open();
    let stale_revision = competing_reader.source_revision("codex").unwrap();
    let position = competing_reader.cursor("codex", "child").unwrap();
    first_reader
        .commit(Batch {
            source: "codex",
            stream: "parent",
            from: 0,
            through: 0,
            events: &[],
            states: &[
                IngestChange::ExpectSourceRevision(stale_revision),
                IngestChange::SetBaseline {
                    key: "fork".into(),
                    cumulative_output: 100,
                },
            ],
        })
        .unwrap();

    let regressive_change = || IngestChange::SetBaseline {
        key: "fork".into(),
        cumulative_output: 90,
    };
    let stale_states = [
        IngestChange::ExpectSourceRevision(stale_revision),
        regressive_change(),
    ];
    let unguarded_states = [regressive_change()];
    let current_revision = first_reader.source_revision("codex").unwrap();
    let ambiguous_states = [
        IngestChange::ExpectSourceRevision(current_revision),
        IngestChange::ExpectSourceRevision(stale_revision),
        regressive_change(),
    ];
    for states in [&stale_states[..], &unguarded_states, &ambiguous_states] {
        assert!(
            competing_reader
                .commit(Batch {
                    source: "codex",
                    stream: "child",
                    from: position,
                    through: position,
                    events: &[Candidate {
                        key: "derived-from-stale-state".into(),
                        ..Candidate::default()
                    }],
                    states,
                })
                .is_err()
        );
        assert_eq!(first_reader.baseline("codex", "fork").unwrap(), Some(100));
        assert!(
            first_reader
                .get("codex", "derived-from-stale-state")
                .unwrap()
                .is_none()
        );
        assert_eq!(first_reader.cursor("codex", "child").unwrap(), position);
        assert_eq!(
            first_reader.source_revision("codex").unwrap(),
            current_revision
        );
    }

    competing_reader
        .commit(Batch {
            source: "codex",
            stream: "child",
            from: position,
            through: position,
            events: &[],
            states: &[
                IngestChange::ExpectSourceRevision(current_revision),
                IngestChange::SetBaseline {
                    key: "fork".into(),
                    cumulative_output: 100,
                },
            ],
        })
        .unwrap();
    assert_eq!(
        first_reader.source_revision("codex").unwrap(),
        current_revision
    );
}

#[test]
fn invalid_usage_rolls_back_events_cursor_state_and_revisions() {
    use agent_usage_monitor::ledger::{Error, IngestChange, Pending};

    let file = TestDb::new();
    let ledger = file.open();
    let booked = Candidate {
        key: "existing".into(),
        revision: 1,
        tokens: Tokens {
            output: Some(8),
            ..Tokens::default()
        },
        ..Candidate::default()
    };
    ledger
        .commit(Batch {
            source: "codex",
            stream: "log",
            from: 0,
            through: 10,
            events: std::slice::from_ref(&booked),
            states: &[
                IngestChange::ExpectSourceRevision(0),
                IngestChange::SetBaseline {
                    key: "base".into(),
                    cumulative_output: 10,
                },
                IngestChange::SetPending {
                    key: "waiting".into(),
                    cumulative_output: 18,
                    dependency_key: "base".into(),
                },
            ],
        })
        .unwrap();
    let row = ledger.get("codex", "existing").unwrap().unwrap();
    let source_revision = ledger.source_revision("codex").unwrap();
    let history = ledger.historical_revision().unwrap();
    assert_eq!(history, 0, "the first insertion does not revise history");
    let corrected = Candidate {
        revision: 2,
        tokens: Tokens {
            output: Some(10),
            ..Tokens::default()
        },
        ..booked
    };
    let extra = Candidate {
        key: "new".into(),
        ..Candidate::default()
    };
    let invalid = Candidate {
        key: "contradictory-usage".into(),
        tokens: Tokens {
            total_input: Some(7),
            cache_read: Some(8),
            ..Tokens::default()
        },
        ..Candidate::default()
    };
    let changes = [
        IngestChange::ExpectSourceRevision(source_revision),
        IngestChange::SetBaseline {
            key: "base".into(),
            cumulative_output: 12,
        },
        IngestChange::RemovePending {
            key: "waiting".into(),
        },
    ];
    assert!(matches!(ledger.commit(Batch {
        source: "codex",
        stream: "log",
        from: 10,
        through: 20,
        events: &[corrected.clone(), extra.clone(), invalid],
        states: &changes,
    }), Err(Error::InvalidEvent { key, .. }) if key == "contradictory-usage"));
    drop(ledger);

    let ledger = file.open();
    assert_eq!(ledger.cursor("codex", "log").unwrap(), 10);
    assert_eq!(ledger.source_revision("codex").unwrap(), source_revision);
    assert_eq!(ledger.historical_revision().unwrap(), history);
    assert_eq!(ledger.baseline("codex", "base").unwrap(), Some(10));
    assert_eq!(
        ledger.pending("codex", "waiting").unwrap(),
        Some(Pending {
            cumulative_output: 18,
            dependency_key: "base".into(),
        })
    );
    assert_eq!(ledger.get("codex", "existing").unwrap(), Some(row));
    assert!(ledger.get("codex", "new").unwrap().is_none());

    ledger
        .commit(Batch {
            source: "codex",
            stream: "log",
            from: 10,
            through: 20,
            events: &[corrected, extra],
            states: &changes,
        })
        .unwrap();
    drop(ledger);

    let ledger = file.open();
    let corrected = ledger.get("codex", "existing").unwrap().unwrap();
    let inserted = ledger.get("codex", "new").unwrap().unwrap();
    assert_eq!(corrected.revision, 2);
    assert_eq!(inserted.first_ingest_seq, corrected.first_ingest_seq + 1);
    assert_eq!(ledger.historical_revision().unwrap(), history + 1);
    assert_eq!(
        ledger.source_revision("codex").unwrap(),
        source_revision + 1
    );
    assert_eq!(ledger.cursor("codex", "log").unwrap(), 20);
    assert_eq!(ledger.baseline("codex", "base").unwrap(), Some(12));
    assert_eq!(ledger.pending("codex", "waiting").unwrap(), None);
}

#[test]
fn time_queries_use_only_trusted_timestamps_and_corrections_keep_attribution() {
    let file = TestDb::new();
    let ledger = file.open();
    let timed = |key: &str, occurred_at_ms| Candidate {
        key: key.into(),
        revision: 1,
        occurred_at_ms,
        ..Candidate::default()
    };
    let original = Candidate {
        raw_model: Some("reported-model".into()),
        session: Some("thread-1".into()),
        response: Some("response-1".into()),
        ..timed("a", Some(0))
    };
    ledger
        .commit(Batch {
            source: "codex",
            stream: "log",
            from: 0,
            through: 1,
            events: &[
                timed("b", Some(0)),
                original,
                timed("untimed", None),
                timed("later", Some(5)),
                timed("end", Some(10)),
            ],
            states: &[],
        })
        .unwrap();
    ledger
        .commit(Batch {
            source: "kimi",
            stream: "log",
            from: 0,
            through: 1,
            events: &[timed("a", Some(0))],
            states: &[],
        })
        .unwrap();
    let corrected = Candidate {
        revision: 2,
        tokens: Tokens {
            output: Some(3),
            ..Tokens::default()
        },
        ..timed("a", None)
    };
    for _ in 0..2 {
        ledger
            .commit(Batch {
                source: "codex",
                stream: "log",
                from: 1,
                through: 1,
                events: std::slice::from_ref(&corrected),
                states: &[],
            })
            .unwrap();
    }
    drop(ledger);

    let ledger = file.open();
    let row = ledger.get("codex", "a").unwrap().unwrap();
    assert_eq!(row.occurred_at_ms, Some(0));
    assert_eq!(row.raw_model.as_deref(), Some("reported-model"));
    assert_eq!(row.session.as_deref(), Some("thread-1"));
    assert_eq!(row.response.as_deref(), Some("response-1"));
    assert_eq!(row.tokens.output, Some(3));
    assert_eq!(
        ledger
            .get("codex", "untimed")
            .unwrap()
            .unwrap()
            .occurred_at_ms,
        None
    );
    let ordered = ledger.events_between(0, 10).unwrap();
    let keys: Vec<_> = ordered
        .iter()
        .map(|row| (row.source.as_str(), row.key.as_str()))
        .collect();
    assert_eq!(
        keys,
        [
            ("codex", "later"),
            ("codex", "a"),
            ("codex", "b"),
            ("kimi", "a")
        ]
    );
}

#[test]
fn nonempty_unmarked_database_is_rejected_without_modification() {
    let file = TestDb::new();
    // Create an incompatible fixture; all ledger observations use its public interface.
    let foreign = rusqlite::Connection::open(file.path()).unwrap();
    foreign.execute_batch(
        "CREATE TABLE other_app (data TEXT NOT NULL); INSERT INTO other_app VALUES ('fixture');",
    ).unwrap();
    drop(foreign);
    let before = fs::read(file.path()).unwrap();

    assert!(Ledger::open(file.path()).is_err());
    assert_eq!(fs::read(file.path()).unwrap(), before);
}

#[test]
fn a_newer_schema_is_rejected_without_rewriting_the_database() {
    let file = TestDb::new();
    let ledger = file.open();
    ledger
        .commit(Batch {
            source: "kimi",
            stream: "log",
            from: 0,
            through: 12,
            events: &[Candidate {
                key: "durable".into(),
                ..Candidate::default()
            }],
            states: &[],
        })
        .unwrap();
    let existing = ledger.get("kimi", "durable").unwrap().unwrap();
    drop(ledger);

    // Simulate a future binary changing the schema marker on a genuine ledger fixture.
    let fixture = rusqlite::Connection::open(file.path()).unwrap();
    let original_version: i32 = fixture
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    fixture
        .pragma_update(None, "user_version", i32::MAX)
        .unwrap();
    drop(fixture);
    let before = fs::read(file.path()).unwrap();

    assert!(Ledger::open(file.path()).is_err());
    assert_eq!(fs::read(file.path()).unwrap(), before);

    let fixture = rusqlite::Connection::open(file.path()).unwrap();
    fixture
        .pragma_update(None, "user_version", original_version)
        .unwrap();
    drop(fixture);
    let ledger = file.open();
    assert_eq!(ledger.get("kimi", "durable").unwrap(), Some(existing));
    assert_eq!(ledger.cursor("kimi", "log").unwrap(), 12);
}
