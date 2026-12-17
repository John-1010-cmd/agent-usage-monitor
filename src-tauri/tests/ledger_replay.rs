use agent_usage_monitor::{
    codex::{Evidence, Observation, normalize},
    ledger::{Batch, Candidate, Ledger, Row},
    pricing::{Price, Tokens},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs,
    io::ErrorKind,
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

struct ReplayDb(PathBuf);

impl ReplayDb {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let dir = root.join(format!(
                "ledger-replay-{}-{}",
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
        Ledger::open(self.0.join("usage.sqlite3")).expect("open the isolated SQLite ledger")
    }
}

impl Drop for ReplayDb {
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

#[derive(Deserialize)]
struct MixedCoverage {
    synthetic: bool,
    price: Price,
    a: Sample,
    b: Sample,
    c: Sample,
    output_only: Sample,
    invalid_inclusive: Sample,
}

impl MixedCoverage {
    fn load() -> Self {
        let fixture: Self = serde_json::from_str(include_str!("fixtures/ledger/ac1-05.json"))
            .expect("read the synthetic AC1-05 fixture");
        assert!(fixture.synthetic);
        fixture
    }
}

#[derive(Deserialize)]
struct Sample {
    source: String,
    key: String,
    tokens: Tokens,
}

impl Sample {
    fn candidate(&self, price: &Price) -> Candidate {
        Candidate {
            key: self.key.clone(),
            revision: 1,
            raw_model: Some(price.price_key.clone()),
            tokens: self.tokens.clone(),
            price: Some(price.clone()),
            ..Candidate::default()
        }
    }

    fn read(&self, ledger: &Ledger) -> Row {
        ledger
            .get(&self.source, &self.key)
            .unwrap_or_else(|error| panic!("read {}/{}: {error}", self.source, self.key))
            .unwrap_or_else(|| panic!("missing {}/{}", self.source, self.key))
    }
}

#[test]
fn inclusive_input_and_its_price_survive_reopening_the_ledger() {
    let fixture = MixedCoverage::load();
    let a = &fixture.a;
    let db = ReplayDb::new();
    {
        let ledger = db.open();
        ledger
            .commit(Batch {
                source: &a.source,
                stream: "rollout",
                from: 0,
                through: 1,
                events: &[a.candidate(&fixture.price)],
                states: &[],
            })
            .unwrap();
    }

    let ledger = db.open();
    assert_eq!(ledger.cursor(&a.source, "rollout").unwrap(), 1);
    let row = ledger.get(&a.source, &a.key).unwrap().expect("entry A");
    assert_eq!(row.key, "synthetic-a");
    assert_eq!(
        row.tokens.normalized().unwrap(),
        Tokens {
            new_input: Some(100),
            cache_read: Some(400),
            cache_write: Some(50),
            output: Some(20),
            total_input: Some(550),
        }
    );
    assert_eq!(row.tokens.known_total().unwrap(), (570, true));
    assert_eq!(row.tokens.cache_ratio_parts().unwrap(), Some((400, 550)));
    assert_eq!(row.price.as_ref(), Some(&fixture.price));
    let charge = row.charge.expect("A has an exact charge");
    assert_eq!(
        charge.components,
        ["0.0002", "0.00008", "0.000125", "0.0002"]
    );
    assert_eq!(charge.total, "0.000605");
}

fn submit(ledger: &Ledger, source: &str, stream: &str, progress: Range<u64>, events: &[Candidate]) {
    ledger
        .commit(Batch {
            source,
            stream,
            from: progress.start,
            through: progress.end,
            events,
            states: &[],
        })
        .unwrap_or_else(|error| panic!("commit {source}/{stream} {progress:?}: {error}"));
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Totals {
    known_tokens: u64,
    incomplete_rows: usize,
    cache_ratio: (u64, u64),
    cache_coverage: (usize, usize),
    estimate_coverage: (usize, usize),
    charge_ten_millionths_usd: u64,
}

// Test-only reconciliation of public rows; there is no dashboard query in this test.
fn reconcile(rows: &[Row]) -> Totals {
    let mut totals = Totals {
        cache_coverage: (0, rows.len()),
        estimate_coverage: (0, rows.len()),
        ..Totals::default()
    };
    for row in rows {
        let (known, complete) = row.tokens.known_total().unwrap();
        totals.known_tokens += known;
        totals.incomplete_rows += usize::from(!complete);
        if let Some((hits, total)) = row.tokens.cache_ratio_parts().unwrap() {
            totals.cache_ratio.0 += hits;
            totals.cache_ratio.1 += total;
            totals.cache_coverage.0 += 1;
        }
        if let Some(charge) = &row.charge {
            let (whole, fraction) = charge.total.split_once('.').unwrap_or((&charge.total, ""));
            // These fixture values fit this exact unit. Reject extra precision, never round it.
            assert!(
                fraction.len() <= 7,
                "unexpected precision: {}",
                charge.total
            );
            totals.charge_ten_millionths_usd += format!("{whole}{fraction:0<7}")
                .parse::<u64>()
                .expect("exact fixture charge in units of USD 0.0000001");
            totals.estimate_coverage.0 += 1;
        }
    }
    totals
}

#[test]
fn mixed_coverage_agrees_across_full_scan_split_restart_and_another_cursor() {
    let MixedCoverage {
        price,
        a,
        b,
        c,
        output_only,
        ..
    } = MixedCoverage::load();
    let source = a.source.as_str();
    let other = c.source.as_str();
    assert_ne!(source, other);
    let ab = [a.candidate(&price), b.candidate(&price)];
    let cd = [c.candidate(&price), output_only.candidate(&price)];
    let read = |ledger: &Ledger| [&a, &b, &c, &output_only].map(|sample| sample.read(ledger));

    let full_db = ReplayDb::new();
    {
        let ledger = full_db.open();
        submit(&ledger, source, "rollout", 0..2, &ab);
        submit(&ledger, other, "rollout", 0..2, &cd);
    }
    let full = read(&full_db.open());

    let split_db = ReplayDb::new();
    submit(&split_db.open(), source, "rollout", 0..1, &ab[..1]);
    {
        let ledger = split_db.open();
        let from = ledger.cursor(source, "rollout").unwrap();
        assert_eq!(from, 1);
        assert_eq!(a.read(&ledger), full[0]);
        assert!(ledger.get(source, &b.key).unwrap().is_none());
        submit(&ledger, source, "rollout", from..2, &ab[1..]);
        submit(&ledger, other, "rollout", 0..1, &cd[..1]);
    }
    let expected = Totals {
        known_tokens: 1148,
        incomplete_rows: 0,
        cache_ratio: (408, 558),
        cache_coverage: (2, 3),
        estimate_coverage: (2, 3),
        charge_ten_millionths_usd: 6066,
    };
    {
        let ledger = split_db.open();
        let from = ledger.cursor(other, "rollout").unwrap();
        assert_eq!(from, 1);
        assert!(ledger.get(other, &output_only.key).unwrap().is_none());
        let initial = [&a, &b, &c].map(|sample| sample.read(&ledger));
        assert_eq!(initial, full[..3]);
        assert_eq!(reconcile(&initial), expected);
        submit(&ledger, other, "rollout", from..2, &cd[1..]);
    }
    {
        let ledger = split_db.open();
        assert_eq!(read(&ledger), full);
        submit(&ledger, source, "rescan", 0..2, &ab);
        submit(&ledger, other, "rescan", 0..2, &cd);
    }
    let ledger = split_db.open();
    for source in [source, other] {
        for stream in ["rollout", "rescan"] {
            assert_eq!(ledger.cursor(source, stream).unwrap(), 2);
        }
    }
    let replayed = read(&ledger);
    assert_eq!(replayed, full);

    let [_, b, c, output_only] = &replayed;
    assert_eq!(
        b.tokens,
        Tokens {
            new_input: Some(0),
            cache_read: Some(8),
            cache_write: Some(0),
            output: Some(0),
            total_input: None,
        }
    );
    assert_eq!(b.tokens.known_total().unwrap(), (8, true));
    assert_eq!(b.tokens.cache_ratio_parts().unwrap(), Some((8, 8)));
    let b_charge = b.charge.as_ref().unwrap();
    assert_eq!(b_charge.components, ["0", "0.0000016", "0", "0"]);
    assert_eq!(b_charge.total, "0.0000016");

    assert_eq!(
        c.tokens,
        Tokens {
            total_input: Some(550),
            output: Some(20),
            ..Tokens::default()
        }
    );
    assert_eq!(c.tokens.known_total().unwrap(), (570, true));
    assert_eq!(c.tokens.cache_ratio_parts().unwrap(), None);
    assert!(c.charge.is_none());

    assert_eq!(
        output_only.tokens,
        Tokens {
            output: Some(1),
            ..Tokens::default()
        }
    );
    assert_eq!(output_only.tokens.known_total().unwrap(), (1, false));
    assert_eq!(
        reconcile(&replayed),
        Totals {
            known_tokens: 1149,
            incomplete_rows: 1,
            cache_coverage: (2, 4),
            estimate_coverage: (2, 4),
            ..expected
        }
    );
}

#[test]
fn cache_read_exceeding_its_inclusive_input_does_not_leave_a_partial_batch() {
    let fixture = MixedCoverage::load();
    let source = fixture.a.source.as_str();
    let stream = "rollout";
    let invalid = &fixture.invalid_inclusive;
    let db = ReplayDb::new();
    let before = {
        let ledger = db.open();
        submit(
            &ledger,
            source,
            stream,
            0..1,
            &[fixture.a.candidate(&fixture.price)],
        );
        let before = fixture.a.read(&ledger);
        let error = ledger
            .commit(Batch {
                source,
                stream,
                from: 1,
                through: 3,
                events: &[
                    fixture.b.candidate(&fixture.price),
                    invalid.candidate(&fixture.price),
                ],
                states: &[],
            })
            .expect_err("a trusted total of 7 cannot include 8 cache reads");
        assert!(
            error
                .to_string()
                .contains("cache tokens exceed total input"),
            "unexpected batch rejection: {error}"
        );
        before
    };

    let ledger = db.open();
    assert_eq!(ledger.cursor(source, stream).unwrap(), 1);
    assert_eq!(fixture.a.read(&ledger), before);
    assert!(ledger.get(source, &fixture.b.key).unwrap().is_none());
    assert!(ledger.get(source, &invalid.key).unwrap().is_none());
}

#[test]
fn codex_pair_evidence_keeps_equal_responses_separate_after_reopen() {
    const FILE: &str = "cases/paired-response.jsonl";
    const MODEL: &str = "synthetic-codex";
    const TIME: (&str, i64) = ("2000-01-03T00:00:01.000Z", 946_857_601_000);
    let scenario: Value =
        serde_json::from_str(include_str!("fixtures/codex/scenario.json")).unwrap();
    assert_eq!(scenario["synthetic"], true);
    let source = scenario["source"].as_str().unwrap();
    let paired = &scenario["cases"]["pairedResponse"];
    let same_call = &paired["sameCall"];
    let records: Vec<Value> = include_str!("fixtures/codex/cases/paired-response.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records[0]["type"], "session_meta");
    let thread = records[0]["payload"]["id"].as_str().unwrap();
    let record_at = |at: &Value| {
        assert_eq!(at["file"], FILE);
        let index = usize::try_from(at["line"].as_u64().unwrap() - 1).unwrap();
        &records[index]
    };
    let response_at = |at: &Value| {
        let record = record_at(at);
        assert_eq!(record["type"], "response.completed");
        assert_eq!(record["timestamp"], TIME.0);
        let response = &record["response"];
        assert_eq!(response["model"], MODEL);
        Observation {
            key: response["id"].as_str().unwrap(),
            thread,
            output_tokens: response["usage"]["output_tokens"].as_u64().unwrap(),
            evidence: Evidence::Response,
        }
    };
    let a = response_at(&same_call["response"]);
    let count_at = &same_call["tokenCount"];
    let count = record_at(count_at);
    assert_eq!(count["type"], "event_msg");
    assert_eq!(count["payload"]["type"], "token_count");
    let paired_count = Observation {
        key: count_at["key"].as_str().unwrap(),
        thread,
        output_tokens: count["payload"]["info"]["last_token_usage"]["output_tokens"]
            .as_u64()
            .unwrap(),
        evidence: Evidence::PairedResponse(a.key),
    };
    let b = response_at(&paired["independentResponse"]);
    let normalized = normalize(&[a, paired_count, b]);
    assert!(normalized.pending.is_empty(), "{:?}", normalized.pending);
    assert_eq!(normalized.entries.len(), 2);
    let events: Vec<_> = normalized
        .entries
        .iter()
        .map(|entry| Candidate {
            key: entry.key.to_owned(),
            revision: 1,
            occurred_at_ms: Some(TIME.1),
            session: Some(entry.thread.to_owned()),
            response: entry.response.map(str::to_owned),
            raw_model: Some(MODEL.to_owned()),
            tokens: Tokens {
                output: Some(entry.output_tokens),
                ..Tokens::default()
            },
            ..Candidate::default()
        })
        .collect();

    let db = ReplayDb::new();
    submit(
        &db.open(),
        source,
        FILE,
        0..u64::try_from(records.len()).unwrap(),
        &events,
    );
    let ledger = db.open();
    assert_eq!(ledger.cursor(source, FILE).unwrap(), 4);
    for key in ["resp_synthetic_pair_a", "resp_synthetic_pair_b"] {
        let row = ledger.get(source, key).unwrap().expect(key);
        assert_eq!(row.key, key);
        assert_eq!(row.response.as_deref(), Some(key));
        assert_eq!(row.session.as_deref(), Some("synthetic-pair-thread"));
        assert_eq!(row.raw_model.as_deref(), Some(MODEL));
        assert_eq!(row.occurred_at_ms, Some(TIME.1));
        assert_eq!(
            row.tokens,
            Tokens {
                output: Some(12),
                ..Tokens::default()
            }
        );
    }
    assert!(ledger.get(source, paired_count.key).unwrap().is_none());
}
