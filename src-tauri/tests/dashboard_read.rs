use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use agent_usage_monitor::{
    dashboard::{Mode, ReadError, Request, Snapshot, Source},
    ledger::{Batch, Candidate, Ledger},
    pricing::{Price, Tokens},
};

struct TestDb(PathBuf);

impl TestDb {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let dir = root.join(format!(
                "dashboard-read-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create isolated dashboard ledger: {error}"),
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
        let removed = fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            removed.expect("remove isolated dashboard ledger");
        }
    }
}

fn append(ledger: &Ledger, source: &str, events: &[Candidate]) {
    let stream = "synthetic-stream";
    let from = ledger.cursor(source, stream).unwrap();
    ledger
        .commit(Batch {
            source,
            stream,
            from,
            through: from + events.len() as u64,
            events,
            states: &[],
        })
        .unwrap();
}

fn local(source: Source, page: u32, snapshot: Option<Snapshot>) -> Request {
    Request {
        mode: Mode::Local,
        source,
        page,
        snapshot,
    }
}

fn event(key: &str, time: Option<i64>, tokens: Tokens) -> Candidate {
    Candidate {
        key: key.into(),
        revision: 1,
        occurred_at_ms: time,
        tokens,
        ..Candidate::default()
    }
}

fn quote(rates: [&str; 4]) -> Price {
    Price {
        version: "synthetic-list".into(),
        price_key: "synthetic-pricing-alias".into(),
        rates: rates.map(String::from),
        multiplier: "1".into(),
    }
}

#[test]
fn the_native_reply_does_not_deliver_a_path_in_place_of_a_model_label() {
    let file = TestDb::new();
    let ledger = file.open();
    let private = "/synthetic-private-project/model";
    append(
        &ledger,
        "kimi",
        &[Candidate {
            raw_model: Some(private.into()),
            ..event(
                "row",
                Some(1),
                Tokens {
                    output: Some(3),
                    ..Tokens::default()
                },
            )
        }],
    );
    let page = ledger.read_dashboard(&local(Source::All, 1, None)).unwrap();
    assert_eq!(page.rows[0].raw_model, None);
    assert!(!serde_json::to_string(&page).unwrap().contains(private));
    assert_eq!(
        ledger
            .get("kimi", "row")
            .unwrap()
            .unwrap()
            .raw_model
            .as_deref(),
        Some(private)
    );
}

#[test]
fn reads_only_booked_timed_kimi_and_codex_history_without_native_identifiers() {
    let file = TestDb::new();
    let ledger = file.open();
    let shared_key = "synthetic-shared-native-event-key";
    let session = "/synthetic-project-name/synthetic-native-session";
    append(
        &ledger,
        "kimi",
        &[
            Candidate {
                session: Some(session.into()),
                response: Some("synthetic-native-response".into()),
                raw_model: Some("raw-kimi-model".into()),
                price: Some(quote(["2", "0.2", "2.5", "10"])),
                ..event(
                    shared_key,
                    Some(10),
                    Tokens {
                        total_input: Some(13),
                        cache_read: Some(5),
                        cache_write: Some(2),
                        output: Some(3),
                        ..Tokens::default()
                    },
                )
            },
            Candidate {
                session: Some(session.into()),
                ..event(
                    "partial",
                    Some(11),
                    Tokens {
                        output: Some(1),
                        ..Tokens::default()
                    },
                )
            },
            event("no-trusted-time", None, Tokens::default()),
        ],
    );
    append(
        &ledger,
        "codex",
        &[Candidate {
            session: Some(session.into()),
            ..event(
                shared_key,
                Some(10),
                Tokens {
                    total_input: Some(21),
                    output: Some(2),
                    ..Tokens::default()
                },
            )
        }],
    );
    append(
        &ledger,
        "claude",
        &[event("out-of-scope", Some(12), Tokens::default())],
    );
    drop(ledger);

    let ledger = file.open();
    let page = ledger.read_dashboard(&local(Source::All, 1, None)).unwrap();
    assert_eq!(page.summary.records, 3);
    assert_eq!(page.summary.known_tokens, "40");
    assert_eq!(page.summary.incomplete_token_records, 1);
    assert_eq!(page.summary.known_cost_usd.as_deref(), Some("0.000048"));
    assert_eq!(page.summary.priced_records, 1);
    assert_eq!((page.page, page.page_count), (1, 1));
    let [partial, codex, kimi] = page.rows.as_slice() else {
        panic!("expected three timed Kimi/Codex rows");
    };
    assert_eq!(partial.source, Source::Kimi);
    assert_eq!(partial.occurred_at_ms, "11");
    assert!(!partial.tokens_complete);
    assert_eq!(partial.known_tokens, "1");
    assert_eq!(partial.new_input, None);
    assert_eq!(codex.source, Source::Codex);
    assert_eq!(codex.known_tokens, "23");
    assert!(codex.tokens_complete);
    assert_eq!(codex.new_input, None);
    assert_eq!(codex.cache_read, None);
    assert_eq!(codex.cost_usd, None);
    assert_eq!(kimi.source, Source::Kimi);
    assert_eq!(kimi.raw_model.as_deref(), Some("raw-kimi-model"));
    assert_eq!(kimi.new_input.as_deref(), Some("6"));
    assert_eq!(kimi.known_tokens, "16");
    assert_eq!(
        kimi.id,
        ledger
            .get("kimi", shared_key)
            .unwrap()
            .unwrap()
            .first_ingest_seq
            .to_string()
    );
    assert_ne!(kimi.id, codex.id);
    let mark = kimi.session_mark.as_deref().unwrap();
    assert!(!mark.is_empty() && mark.len() <= 20);
    assert_eq!(partial.session_mark.as_deref(), Some(mark));
    assert_ne!(codex.session_mark.as_deref().unwrap(), mark);

    let json = serde_json::to_string(&page).unwrap();
    for private in [
        shared_key,
        "synthetic-project-name",
        "synthetic-native-session",
        "synthetic-native-response",
        "synthetic-pricing-alias",
    ] {
        assert!(!json.contains(private), "dashboard exposed {private}");
    }

    let codex = ledger
        .read_dashboard(&local(Source::Codex, 1, None))
        .unwrap();
    assert_eq!(codex.summary.records, 1);
    assert_eq!(codex.summary.known_tokens, "23");
    assert_eq!(codex.summary.known_cost_usd, None);
    assert_eq!(codex.summary.priced_records, 0);
    let kimi = ledger
        .read_dashboard(&local(Source::Kimi, 1, None))
        .unwrap();
    assert_eq!(kimi.summary.records, 2);
    assert_eq!(kimi.summary.known_tokens, "17");
    assert_eq!(kimi.summary.incomplete_token_records, 1);
    assert_eq!(kimi.summary.known_cost_usd.as_deref(), Some("0.000048"));
    assert_eq!(kimi.rows[1].session_mark.as_deref(), Some(mark));
}

#[test]
fn later_pages_stay_in_the_original_view_across_connections_and_appends() {
    let file = TestDb::new();
    let writer = file.open();
    let one_token = Tokens {
        output: Some(1),
        ..Tokens::default()
    };
    let kimi: Vec<_> = (0..21)
        .rev()
        .map(|index| Candidate {
            raw_model: Some(format!("kimi-{index:02}")),
            ..event(
                &format!("synthetic-{index:02}"),
                Some(10),
                one_token.clone(),
            )
        })
        .collect();
    append(&writer, "kimi", &kimi);
    append(
        &writer,
        "codex",
        &[Candidate {
            raw_model: Some("codex-first-at-tie".into()),
            ..event("synthetic-z", Some(10), one_token.clone())
        }],
    );

    let reader = Ledger::open_dashboard_readonly(&file.path())
        .unwrap()
        .unwrap();
    let first = reader.read_dashboard(&local(Source::All, 1, None)).unwrap();
    assert_eq!((first.page, first.page_count), (1, 2));
    assert_eq!(first.summary.records, 22);
    assert_eq!(first.summary.known_tokens, "22");
    assert_eq!(first.rows.len(), 20);
    assert_eq!(
        first.rows[0].raw_model.as_deref(),
        Some("codex-first-at-tie")
    );
    assert_eq!(first.rows[1].raw_model.as_deref(), Some("kimi-00"));
    assert_eq!(first.rows[19].raw_model.as_deref(), Some("kimi-18"));

    // Both a newly reported newer event and a new key with an old trusted time
    // belong to a fresh view only. The reader remains open during these writes.
    append(
        &writer,
        "kimi",
        &[event("newest", Some(11), one_token.clone())],
    );
    append(
        &writer,
        "codex",
        &[event("late-old-key", Some(-1), one_token)],
    );
    drop(reader);
    let reader = Ledger::open_dashboard_readonly(&file.path())
        .unwrap()
        .unwrap();
    let second = reader
        .read_dashboard(&local(Source::All, 2, Some(first.snapshot.clone())))
        .unwrap();
    assert_eq!((second.page, second.page_count), (2, 2));
    assert_eq!(second.summary, first.summary);
    assert_eq!(second.snapshot, first.snapshot);
    assert_eq!(
        second
            .rows
            .iter()
            .map(|row| row.raw_model.as_deref())
            .collect::<Vec<_>>(),
        [Some("kimi-19"), Some("kimi-20")],
    );
    assert_eq!(
        reader
            .read_dashboard(&local(Source::All, 1, Some(first.snapshot.clone())))
            .unwrap(),
        first,
    );

    let fresh = reader.read_dashboard(&local(Source::All, 1, None)).unwrap();
    assert_eq!(fresh.summary.records, 24);
    assert_eq!(fresh.rows[0].occurred_at_ms, "11");
    let fresh_second = reader
        .read_dashboard(&local(Source::All, 2, Some(fresh.snapshot)))
        .unwrap();
    assert_eq!(fresh_second.rows.last().unwrap().occurred_at_ms, "-1");
}

#[test]
fn corrections_and_unreplayable_restores_expire_a_snapshot() {
    let file = TestDb::new();
    let writer = file.open();
    let mut events: Vec<_> = (0..21)
        .map(|index| {
            event(
                &format!("synthetic-{index:02}"),
                Some(index),
                Tokens {
                    output: Some(1),
                    ..Tokens::default()
                },
            )
        })
        .collect();
    append(&writer, "kimi", &events);
    let first = writer
        .read_dashboard(&local(Source::Kimi, 1, None))
        .unwrap();
    let next = local(Source::Kimi, 2, Some(first.snapshot.clone()));
    append(
        &writer,
        "kimi",
        &[Candidate {
            revision: 2,
            raw_model: Some("corrected-after-initial-read".into()),
            ..events[0].clone()
        }],
    );
    assert_eq!(
        writer.read_dashboard(&next),
        Err(ReadError::SnapshotExpired)
    );
    drop(writer);

    // Replace the closed database with a distinct, valid ledger. Its counters,
    // visible first page and totals match; only an off-page detail is different.
    let alternate = TestDb::new();
    let restored_writer = alternate.open();
    events[0].raw_model = Some("different-after-restore".into());
    append(&restored_writer, "kimi", &events);
    drop(restored_writer);
    fs::copy(alternate.path(), file.path()).unwrap();

    let reader = Ledger::open_dashboard_readonly(&file.path())
        .unwrap()
        .unwrap();
    let fresh = reader
        .read_dashboard(&local(Source::Kimi, 1, None))
        .unwrap();
    assert_eq!(fresh.snapshot.revision, first.snapshot.revision);
    assert_eq!(fresh.snapshot.watermark, first.snapshot.watermark);
    assert_eq!(fresh.rows, first.rows);
    assert_eq!(fresh.summary, first.summary);
    assert_eq!(
        reader.read_dashboard(&next),
        Err(ReadError::SnapshotExpired)
    );
}

#[test]
fn empty_history_has_one_page_and_rejects_invalid_page_or_snapshot_requests() {
    let file = TestDb::new();
    let ledger = file.open();
    let page = ledger.read_dashboard(&local(Source::All, 1, None)).unwrap();
    assert_eq!((page.page, page.page_count), (1, 1));
    assert!(page.rows.is_empty());
    assert_eq!(page.summary.records, 0);
    assert_eq!(page.summary.known_tokens, "0");
    assert_eq!(page.summary.incomplete_token_records, 0);
    assert_eq!(page.summary.priced_records, 0);
    assert_eq!(page.summary.known_cost_usd, None);
    for number in [0, 2, u32::MAX] {
        assert_eq!(
            ledger.read_dashboard(&local(Source::All, number, Some(page.snapshot.clone()))),
            Err(ReadError::InvalidRequest),
        );
    }
    assert_eq!(
        ledger.read_dashboard(&local(Source::All, 2, None)),
        Err(ReadError::InvalidRequest)
    );
    assert_eq!(
        ledger.read_dashboard(&local(Source::Codex, 1, Some(page.snapshot.clone()))),
        Err(ReadError::InvalidRequest),
    );
    assert_eq!(
        ledger.read_dashboard(&Request {
            mode: Mode::Sample,
            ..local(Source::All, 1, Some(page.snapshot.clone()))
        }),
        Err(ReadError::InvalidRequest),
    );
    for bad in [
        Snapshot {
            watermark: "9223372036854775808".into(),
            ..page.snapshot.clone()
        },
        Snapshot {
            revision: "-0".into(),
            ..page.snapshot.clone()
        },
        Snapshot {
            digest: "not-hex".into(),
            ..page.snapshot.clone()
        },
    ] {
        assert_eq!(
            ledger.read_dashboard(&local(Source::All, 1, Some(bad))),
            Err(ReadError::InvalidRequest),
        );
    }
    let mut tampered = page.snapshot;
    let replacement = if tampered.digest.starts_with('0') {
        "1"
    } else {
        "0"
    };
    tampered.digest.replace_range(..1, replacement);
    assert_eq!(
        ledger.read_dashboard(&local(Source::All, 1, Some(tampered))),
        Err(ReadError::SnapshotExpired),
    );
}

fn complete_input(new_input: u64) -> Tokens {
    Tokens {
        new_input: Some(new_input),
        cache_read: Some(0),
        cache_write: Some(0),
        output: Some(0),
        ..Tokens::default()
    }
}

#[test]
fn large_counts_and_decimal_charges_stay_exact_and_zero_is_a_price() {
    let file = TestDb::new();
    let ledger = file.open();
    append(
        &ledger,
        "kimi",
        &[
            Candidate {
                price: Some(quote(["1", "0", "0", "0"])),
                ..event("large", Some(1), complete_input(9_007_199_254_740_993))
            },
            Candidate {
                price: Some(quote(["0.00001", "0", "0", "0"])),
                ..event("fraction", Some(2), complete_input(1))
            },
        ],
    );
    append(
        &ledger,
        "codex",
        &[
            Candidate {
                price: Some(quote(["1", "0", "0", "0"])),
                ..event("true-zero", Some(3), complete_input(0))
            },
            event(
                "known-output-only",
                Some(4),
                Tokens {
                    output: Some(u64::MAX),
                    ..Tokens::default()
                },
            ),
        ],
    );
    let all = ledger.read_dashboard(&local(Source::All, 1, None)).unwrap();
    assert_eq!(all.summary.known_tokens, "18455751272964292609");
    assert_eq!(
        all.summary.known_cost_usd.as_deref(),
        Some("9007199254.74099300001")
    );
    assert_eq!(all.summary.incomplete_token_records, 1);
    assert_eq!(all.summary.priced_records, 3);
    assert_eq!(all.summary.records, 4);
    assert_eq!(all.rows[3].known_tokens, "9007199254740993");
    assert_eq!(all.rows[3].cost_usd.as_deref(), Some("9007199254.740993"));

    let codex = ledger
        .read_dashboard(&local(Source::Codex, 1, None))
        .unwrap();
    assert_eq!(codex.summary.known_tokens, "18446744073709551615");
    assert_eq!(codex.summary.known_cost_usd.as_deref(), Some("0"));
    assert_eq!(codex.summary.priced_records, 1);
    assert_eq!(codex.rows[1].cost_usd.as_deref(), Some("0"));
    assert_eq!(codex.rows[0].cost_usd, None);
}

#[test]
fn arithmetic_overflow_returns_an_error_instead_of_truncating_totals() {
    let file = TestDb::new();
    let ledger = file.open();
    append(
        &ledger,
        "codex",
        &[event(
            "per-event-token-overflow",
            Some(1),
            Tokens {
                total_input: Some(u64::MAX),
                output: Some(1),
                ..Tokens::default()
            },
        )],
    );
    append(
        &ledger,
        "kimi",
        &[
            Candidate {
                price: Some(quote(["4000000", "0", "0", "0"])),
                ..event("large-unit", Some(2), complete_input(1))
            },
            Candidate {
                price: Some(quote(["0.00000000000000000000000000000001", "0", "0", "0"])),
                ..event("small-unit", Some(3), complete_input(1))
            },
        ],
    );
    for source in [Source::Codex, Source::Kimi] {
        assert_eq!(
            ledger.read_dashboard(&local(source, 1, None)),
            Err(ReadError::LedgerUnavailable),
        );
    }
}

#[test]
fn corrupt_booked_usage_or_charge_is_an_error_not_a_partial_summary() {
    for (update, malformed) in [
        ("UPDATE usage_events SET tokens = ?1", "not-usage-json"),
        (
            "UPDATE usage_events SET tokens = ?1",
            r#"{"cache_read":4,"total_input":3}"#,
        ),
        (
            "UPDATE usage_events SET charge = ?1",
            r#"{"components":["0","0","0","0"],"total":"0.1e-6"}"#,
        ),
        (
            "UPDATE usage_events SET charge = ?1",
            r#"{"components":["broken","0","0","0"],"total":"0"}"#,
        ),
        (
            "UPDATE usage_events SET charge = ?1",
            r#"{"components":["0","0","0","0"],"total":"1"}"#,
        ),
    ] {
        let file = TestDb::new();
        let ledger = file.open();
        append(
            &ledger,
            "kimi",
            &[event("fixture", Some(1), complete_input(1))],
        );
        drop(ledger);
        // Build an invalid persisted fixture; only observe behavior via the public reader.
        let fixture = rusqlite::Connection::open(file.path()).unwrap();
        fixture.execute(update, [malformed]).unwrap();
        drop(fixture);
        let reader = Ledger::open_dashboard_readonly(&file.path())
            .unwrap()
            .unwrap();
        assert_eq!(
            reader.read_dashboard(&local(Source::All, 1, None)),
            Err(ReadError::LedgerUnavailable),
        );
    }
}
