use agent_usage_monitor::{
    kimi::{Binding, Detail, Identity, Kind, Progress, WireInput, sync_file},
    ledger::{Ledger, Row},
    pricing::Tokens,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const SOURCE: &str = "kimi";
const INCREMENTAL: &str = "incremental";
const REPLAY: &str = "replay";
const TURN_KEY: &str = "turn:fixture-turn-a";
const A_KEY: &str = "step:fixture-a";
const B_KEY: &str = "step:fixture-b";
const SESSION: &str = "fixture-session-a";
const TURN_MS: i64 = 1_735_689_603_300;
const A_MS: i64 = 1_735_689_603_100;
const B_MS: i64 = 1_735_689_603_200;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let root = tmp.join(format!(
                "kimi-wire-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&root) {
                Ok(()) => return Self(root),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {root:?}: {error}"),
            }
        }
    }

    fn sessions(&self) -> PathBuf {
        self.0.join("sessions")
    }

    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).expect("open isolated SQLite ledger")
    }

    fn append(&self, relative_wire: &Path, bytes: &[u8]) -> u64 {
        let wire = self.sessions().join(relative_wire);
        fs::create_dir_all(wire.parent().unwrap()).unwrap();
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(wire)
            .unwrap();
        let at = file.metadata().unwrap().len();
        file.write_all(bytes).unwrap();
        at
    }

    fn sync(
        &self,
        relative_wire: &Path,
        stream: &str,
        binding: impl FnMut(u64, Kind) -> Option<Binding>,
    ) -> Progress {
        sync_file(
            &self.open(),
            WireInput {
                sessions_root: &self.sessions(),
                relative_wire,
                stream,
            },
            binding,
        )
        .unwrap_or_else(|error| panic!("sync {stream}: {error}"))
    }
}

impl Drop for Sandbox {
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
struct Scenario {
    synthetic: bool,
    source: String,
    files: Vec<String>,
    inputs: Inputs,
    runs: Vec<Run>,
    expected: FinalOracle,
}

impl Scenario {
    fn load() -> Self {
        let scenario: Self = serde_json::from_str(include_str!("fixtures/kimi/scenario.json"))
            .expect("synthetic Kimi scenario");
        assert!(scenario.synthetic);
        assert_eq!(scenario.source, SOURCE);
        scenario
    }
}

#[derive(Deserialize)]
struct Inputs {
    turn: TurnInput,
    coverage: CoverageInput,
    responses: Vec<ResponseInput>,
}

impl Inputs {
    fn binding(&self, file: &str, line: usize, kind: Kind) -> Option<Binding> {
        if self.turn.fallback.matches(file, line) {
            assert_eq!(kind, Kind::Turn);
            return Some(Binding::Fallback(self.turn.identity()));
        }
        if self.coverage.available_on.matches(file, line) {
            assert_eq!(kind, Kind::TurnEnd);
            assert_eq!(self.coverage.turn_key, self.turn.key);
            return Some(Binding::Complete {
                turn: self.turn.identity(),
                steps: self.coverage.complete_response_keys.clone(),
            });
        }
        for response in &self.responses {
            let expected = if response.end.matches(file, line) {
                Kind::StepEnd
            } else if response.model_link.matches(file, line) {
                Kind::UsageRecord
            } else {
                continue;
            };
            assert_eq!(kind, expected);
            assert_eq!(response.turn_key, self.turn.key);
            return Some(Binding::Member {
                turn: self.turn.identity(),
                step: Identity {
                    key: response.key.clone(),
                    session: self.turn.session_id.clone(),
                    agent: Some(response.agent_id.clone()),
                    parent_agent: Some(response.parent_agent_id.clone()),
                },
            });
        }
        None
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CoverageInput {
    turn_key: String,
    available_on: RecordAt,
    complete_response_keys: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResponseInput {
    key: String,
    turn_key: String,
    agent_id: String,
    parent_agent_id: String,
    end: RecordAt,
    model_link: RecordAt,
}

#[derive(Deserialize)]
struct Delivery {
    file: String,
    lines: Vec<usize>,
}

#[derive(Deserialize)]
struct Run {
    id: String,
    steps: Vec<RunStep>,
}

#[derive(Deserialize)]
struct RunStep {
    read: Option<Delivery>,
    #[serde(default)]
    restart: bool,
    #[serde(default)]
    rescan: bool,
    expect: Option<CheckpointOracle>,
}

// Fixture `activeRows` has no history-ledger equivalent. `pendingCoverage` is
// not quarantine: the fixed row set and deferred count are the public checks.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckpointOracle {
    event_keys: Vec<String>,
    total_output_tokens: u64,
    #[serde(default)]
    model_aliases: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalOracle {
    events: Vec<EventOracle>,
    total_output_tokens: u64,
    pending_records: Vec<Delivery>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventOracle {
    key: String,
    output_tokens: u64,
    model_alias: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnInput {
    key: String,
    session_id: String,
    agent_id: String,
    fallback: RecordAt,
}

impl TurnInput {
    fn identity(&self) -> Identity {
        Identity {
            key: self.key.clone(),
            session: self.session_id.clone(),
            agent: Some(self.agent_id.clone()),
            parent_agent: None,
        }
    }
}

#[derive(Deserialize)]
struct RecordAt {
    file: String,
    line: usize,
}

impl RecordAt {
    fn matches(&self, file: &str, line: usize) -> bool {
        self.file == file && self.line == line
    }
}

struct FixtureWire {
    name: String,
    relative: PathBuf,
    lines: Vec<Vec<u8>>,
    offsets: BTreeMap<u64, usize>,
    len: u64,
}

impl FixtureWire {
    fn new(name: &str) -> Self {
        let directory = name.strip_suffix(".wire.jsonl").expect("wire fixture name");
        let directory = Path::new(directory);
        assert_eq!(directory.file_name(), Some(directory.as_os_str()));
        let relative = directory.join("wire.jsonl");
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/kimi")
            .join(name);
        let bytes = fs::read(&path).unwrap_or_else(|error| panic!("read {path:?}: {error}"));
        assert_eq!(bytes.last(), Some(&b'\n'), "fixture records are complete");
        Self {
            name: name.to_owned(),
            relative,
            lines: bytes
                .split_inclusive(|byte| *byte == b'\n')
                .map(<[u8]>::to_vec)
                .collect(),
            offsets: BTreeMap::new(),
            len: 0,
        }
    }

    fn append(&mut self, db: &Sandbox, lines: &[usize]) -> Range<u64> {
        let from = self.len;
        for &line in lines {
            assert_eq!(line, self.offsets.len() + 1, "append lines in file order");
            let bytes = &self.lines[line - 1];
            let at = db.append(&self.relative, bytes);
            assert_eq!(at, self.len, "append at the actual start byte");
            self.offsets.insert(at, line);
            self.len += u64::try_from(bytes.len()).unwrap();
        }
        from..self.len
    }

    fn stream(&self, generation: &str) -> String {
        format!(
            "{generation}:{}",
            self.name.strip_suffix(".wire.jsonl").unwrap()
        )
    }

    fn sync(&self, db: &Sandbox, generation: &str, inputs: &Inputs) -> Progress {
        db.sync(&self.relative, &self.stream(generation), |at, kind| {
            let line = self
                .offsets
                .get(&at)
                .expect("start byte of an appended line");
            inputs.binding(&self.name, *line, kind)
        })
    }
}

#[test]
fn legacy_turn_is_read_from_wire_and_survives_reopen() {
    let scenario = Scenario::load();
    let db = Sandbox::new();
    let mut parent = FixtureWire::new("parent.wire.jsonl");
    let bytes = parent.append(&db, &[1, 2]);
    assert_eq!(
        parent.sync(&db, INCREMENTAL, &scenario.inputs),
        Progress {
            from: 0,
            through: bytes.end,
            complete_lines: 2,
            partial_tail: false
        }
    );

    let ledger = db.open();
    assert_eq!(
        ledger.cursor(SOURCE, &parent.stream(INCREMENTAL)).unwrap(),
        bytes.end
    );
    let row = ledger
        .get(SOURCE, TURN_KEY)
        .unwrap()
        .expect("bound legacy 30");
    assert_eq!(row.occurred_at_ms, Some(TURN_MS));
    assert_eq!(row.session.as_deref(), Some("fixture-session-a"));
    assert_eq!(
        row.tokens,
        Tokens {
            output: Some(30),
            ..Tokens::default()
        }
    );
    assert_eq!(ledger.events_between(i64::MIN, i64::MAX).unwrap(), [row]);
}

fn read_checkpoint(
    ledger: &Ledger,
    point: &str,
    oracle: &CheckpointOracle,
    final_oracle: &FinalOracle,
) -> Vec<Row> {
    let rows = ledger.events_between(i64::MIN, i64::MAX).unwrap();
    let actual_keys: BTreeSet<_> = rows.iter().map(|row| row.key.as_str()).collect();
    let expected_keys: BTreeSet<_> = oracle.event_keys.iter().map(String::as_str).collect();
    assert_eq!(actual_keys, expected_keys, "{point}: event keys");
    assert_eq!(rows.len(), oracle.event_keys.len(), "{point}: event count");
    assert_eq!(
        rows.iter()
            .map(|row| row.tokens.output.expect("known output"))
            .sum::<u64>(),
        oracle.total_output_tokens,
        "{point}: output sum"
    );
    for (key, time, agent, parent, duration) in [
        (TURN_KEY, TURN_MS, "fixture-parent", None, None),
        (
            A_KEY,
            A_MS,
            "fixture-child-a",
            Some("fixture-parent"),
            Some(900),
        ),
        (
            B_KEY,
            B_MS,
            "fixture-child-b",
            Some("fixture-parent"),
            Some(1300),
        ),
    ] {
        let from_history = rows.iter().find(|row| row.key == key);
        let by_key = ledger.get(SOURCE, key).unwrap();
        assert_eq!(by_key.as_ref(), from_history, "{point}: get {key}");
        let detail = ledger.kimi_detail(key).unwrap();
        let Some(row) = from_history else {
            assert_eq!(detail, None, "{point}: no detail for hidden {key}");
            continue;
        };
        let output = if key == TURN_KEY {
            30
        } else {
            final_oracle
                .events
                .iter()
                .find(|event| event.key == key)
                .unwrap()
                .output_tokens
        };
        assert_eq!(row.source, SOURCE, "{point}: source for {key}");
        assert_eq!(
            row.occurred_at_ms,
            Some(time),
            "{point}: source time for {key}"
        );
        assert_eq!(
            row.session.as_deref(),
            Some(SESSION),
            "{point}: session for {key}"
        );
        assert_eq!(
            row.raw_model.as_ref(),
            oracle.model_aliases.get(key),
            "{point}: model for {key}"
        );
        assert!(
            row.price.is_none() && row.charge.is_none(),
            "{point}: no price for {key}"
        );
        assert_eq!(
            row.tokens,
            Tokens {
                output: Some(output),
                ..Tokens::default()
            },
            "{point}: buckets for {key}"
        );
        assert_eq!(
            detail,
            Some(Detail {
                agent: Some(agent.into()),
                parent_agent: parent.map(str::to_owned),
                generation_ms: duration,
                ttft_ms: None,
            }),
            "{point}: detail for {key}"
        );
    }
    rows
}

fn reopened_checkpoint(
    db: &Sandbox,
    point: &str,
    oracle: &CheckpointOracle,
    final_oracle: &FinalOracle,
    wires: &BTreeMap<String, FixtureWire>,
    rescanned: &BTreeSet<&str>,
) -> Vec<Row> {
    let ledger = db.open();
    let rows = read_checkpoint(&ledger, point, oracle, final_oracle);
    for (name, wire) in wires {
        for (generation, through) in [
            (INCREMENTAL, wire.len),
            (
                REPLAY,
                if rescanned.contains(name.as_str()) {
                    wire.len
                } else {
                    0
                },
            ),
        ] {
            assert_eq!(
                ledger.cursor(SOURCE, &wire.stream(generation)).unwrap(),
                through,
                "{point}: saved cursor for {generation}/{name}"
            );
        }
    }
    let deferred = final_oracle
        .pending_records
        .iter()
        .map(|pending| {
            let wire = &wires[&pending.file];
            pending
                .lines
                .iter()
                .filter(|&&line| line <= wire.offsets.len())
                .count()
        })
        .sum::<usize>();
    assert_eq!(
        ledger.kimi_deferred_count().unwrap(),
        deferred,
        "{point}: deferred count"
    );
    rows
}

fn replay(run_id: &str) {
    let Scenario {
        files,
        inputs,
        runs,
        expected,
        ..
    } = Scenario::load();
    let run = runs
        .into_iter()
        .find(|run| run.id == run_id)
        .expect("fixture run");
    let db = Sandbox::new();
    let mut wires: BTreeMap<_, _> = files
        .iter()
        .map(|file| (file.clone(), FixtureWire::new(file)))
        .collect();
    let initially_empty = CheckpointOracle::default();
    let mut oracle = &initially_empty;
    let mut rescanned = BTreeSet::new();
    let mut first_bookings = BTreeMap::new();
    for (index, step) in run.steps.iter().enumerate() {
        let point = format!("{run_id} checkpoint {}", index + 1);
        match (&step.read, step.restart, step.rescan) {
            (Some(read), false, false) => {
                let wire = wires.get_mut(&read.file).expect("listed input file");
                let bytes = wire.append(&db, &read.lines);
                assert_eq!(
                    wire.sync(&db, INCREMENTAL, &inputs),
                    Progress {
                        from: bytes.start,
                        through: bytes.end,
                        complete_lines: read.lines.len(),
                        partial_tail: false,
                    },
                    "{point}: byte checkpoint"
                );
            }
            (None, true, false) => {}
            (None, false, true) => {
                let before =
                    reopened_checkpoint(&db, &point, oracle, &expected, &wires, &rescanned);
                for name in &files {
                    let wire = &wires[name];
                    assert_ne!(wire.len, 0, "{point}: only rescan delivered files");
                    let point = format!("{point}, rescan {name}");
                    assert_eq!(
                        wire.sync(&db, REPLAY, &inputs),
                        Progress {
                            from: 0,
                            through: wire.len,
                            complete_lines: wire.offsets.len(),
                            partial_tail: false,
                        },
                        "{point}: replay saved the same byte prefix"
                    );
                    assert!(rescanned.insert(name.as_str()));
                    let after =
                        reopened_checkpoint(&db, &point, oracle, &expected, &wires, &rescanned);
                    assert_eq!(
                        after, before,
                        "{point}: replay must not create or revise history"
                    );
                }
            }
            _ => panic!("{point}: expected exactly one delivery action"),
        }
        if let Some(expect) = &step.expect {
            oracle = expect;
        }
        for row in reopened_checkpoint(&db, &point, oracle, &expected, &wires, &rescanned) {
            assert_eq!(
                *first_bookings
                    .entry(row.key.clone())
                    .or_insert(row.first_ingest_seq),
                row.first_ingest_seq,
                "{point}: an existing {} was booked a second time",
                row.key
            );
        }
    }
    assert_eq!(
        rescanned.len(),
        wires.len(),
        "fixture must exercise a second stream generation"
    );
    let final_state = CheckpointOracle {
        event_keys: expected
            .events
            .iter()
            .map(|event| event.key.clone())
            .collect(),
        total_output_tokens: expected.total_output_tokens,
        model_aliases: expected
            .events
            .iter()
            .map(|event| (event.key.clone(), event.model_alias.clone()))
            .collect(),
    };
    read_checkpoint(&db.open(), "final oracle", &final_state, &expected);
}

#[test]
fn ends_wait_for_complete_coverage_then_late_pairs_only_fill_models() {
    replay("ends-before-pairs-and-late-closure");
}

#[test]
fn early_pairs_survive_restart_but_closure_alone_cannot_replace_the_turn() {
    replay("pairs-before-ends-with-concurrent-starts");
}

fn independent(key: &str) -> Binding {
    Binding::Independent(Identity {
        key: key.into(),
        session: "fixture-independent-session".into(),
        agent: Some("fixture-independent-agent".into()),
        parent_agent: None,
    })
}

#[test]
fn an_independent_step_books_without_a_turn_or_an_invented_time() {
    const KEY: &str = "step:independent-no-clock";
    let record = b"{\"type\":\"step.end\",\"payload\":{\"usage\":{\"output_tokens\":7}}}\n";
    let relative = Path::new("independent/wire.jsonl");
    let db = Sandbox::new();
    assert_eq!(db.append(relative, record), 0);
    let end = u64::try_from(record.len()).unwrap();
    assert_eq!(
        db.sync(relative, INCREMENTAL, |at, kind| {
            assert_eq!((at, kind), (0, Kind::StepEnd));
            Some(independent(KEY))
        }),
        Progress {
            from: 0,
            through: end,
            complete_lines: 1,
            partial_tail: false
        }
    );

    let ledger = db.open();
    assert_eq!(ledger.cursor(SOURCE, INCREMENTAL).unwrap(), end);
    let row = ledger.get(SOURCE, KEY).unwrap().expect("independent event");
    assert_eq!(row.occurred_at_ms, None);
    assert_eq!(row.session.as_deref(), Some("fixture-independent-session"));
    assert_eq!(
        row.tokens,
        Tokens {
            output: Some(7),
            ..Tokens::default()
        }
    );
    assert_eq!(row.raw_model, None);
    assert_eq!(
        ledger.kimi_detail(KEY).unwrap(),
        Some(Detail {
            agent: Some("fixture-independent-agent".into()),
            parent_agent: None,
            generation_ms: None,
            ttft_ms: None,
        })
    );
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 0);
    assert!(
        ledger
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_torn_tail_before_rescan_books_once_when_its_record_finishes() {
    const FIRST: &str = "step:equal-a";
    const SECOND: &str = "step:equal-b";
    let text = concat!(
        r#"{"type":"step.end","timestamp":"2025-01-01T00:00:03.100Z","payload":{"usage":{"output_tokens":9},"note":"补"}}"#,
        "\n"
    );
    let record = text.as_bytes();
    let split = text.find('补').unwrap() + 1;
    let relative = Path::new("tail/wire.jsonl");
    let db = Sandbox::new();
    let prefix = u64::try_from(record.len()).unwrap();
    let end = 2 * prefix;
    assert_eq!(db.append(relative, record), 0);
    assert_eq!(db.append(relative, &record[..split]), prefix);

    // The two identical wire payloads have different independently proven keys.
    let binding = |second_complete| {
        move |at, kind| {
            assert_eq!(kind, Kind::StepEnd);
            let key = match at {
                0 => FIRST,
                at if at == prefix && second_complete => SECOND,
                _ => panic!("no binding for an unfinished record at byte {at}"),
            };
            Some(independent(key))
        }
    };
    let snapshot = |keys: &[&str], incremental, replay| {
        let ledger = db.open();
        assert_eq!(ledger.cursor(SOURCE, INCREMENTAL).unwrap(), incremental);
        assert_eq!(ledger.cursor(SOURCE, REPLAY).unwrap(), replay);
        assert_eq!(ledger.kimi_deferred_count().unwrap(), 0);
        let rows = ledger.events_between(i64::MIN, i64::MAX).unwrap();
        assert_eq!(
            rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
            keys
        );
        for key in [FIRST, SECOND] {
            let by_key = ledger.get(SOURCE, key).unwrap();
            assert_eq!(by_key.as_ref(), rows.iter().find(|row| row.key == key));
        }
        for row in &rows {
            assert_eq!(row.occurred_at_ms, Some(A_MS));
            assert_eq!(
                row.tokens,
                Tokens {
                    output: Some(9),
                    ..Tokens::default()
                }
            );
        }
        rows
    };

    let with_tail = Progress {
        from: 0,
        through: prefix,
        complete_lines: 1,
        partial_tail: true,
    };
    assert_eq!(db.sync(relative, INCREMENTAL, binding(false)), with_tail);
    let before = snapshot(&[FIRST], prefix, 0);
    assert_eq!(db.sync(relative, REPLAY, binding(false)), with_tail);
    assert_eq!(snapshot(&[FIRST], prefix, prefix), before);

    assert_eq!(
        db.append(relative, &record[split..]),
        prefix + u64::try_from(split).unwrap()
    );
    let complete = Progress {
        from: prefix,
        through: end,
        complete_lines: 1,
        partial_tail: false,
    };
    assert_eq!(db.sync(relative, REPLAY, binding(true)), complete);
    let booked = snapshot(&[FIRST, SECOND], prefix, end);
    assert_eq!(booked[0], before[0]);
    assert_eq!(db.sync(relative, INCREMENTAL, binding(true)), complete);
    assert_eq!(snapshot(&[FIRST, SECOND], end, end), booked);
}

#[test]
fn a_raw_turn_end_and_the_right_sum_are_not_coverage_evidence() {
    let scenario = Scenario::load();
    let db = Sandbox::new();
    let mut parent = FixtureWire::new("parent.wire.jsonl");
    parent.append(&db, &[1, 2]);
    parent.sync(&db, INCREMENTAL, &scenario.inputs);
    for name in ["child-a.wire.jsonl", "child-b.wire.jsonl"] {
        let mut wire = FixtureWire::new(name);
        wire.append(&db, &[1, 2]);
        wire.sync(&db, INCREMENTAL, &scenario.inputs);
    }

    let bytes = parent.append(&db, &[3]);
    let stream = parent.stream(INCREMENTAL);
    assert_eq!(
        db.sync(&parent.relative, &stream, |at, kind| {
            assert_eq!((at, kind), (bytes.start, Kind::TurnEnd));
            None
        }),
        Progress {
            from: bytes.start,
            through: bytes.end,
            complete_lines: 1,
            partial_tail: false
        }
    );
    let ledger = db.open();
    assert_eq!(ledger.cursor(SOURCE, &stream).unwrap(), bytes.end);
    let legacy = ledger
        .get(SOURCE, TURN_KEY)
        .unwrap()
        .expect("keep the legacy aggregate");
    assert_eq!(legacy.tokens.output, Some(30));
    assert_eq!(ledger.events_between(i64::MIN, i64::MAX).unwrap(), [legacy]);
    for key in [A_KEY, B_KEY] {
        assert!(ledger.get(SOURCE, key).unwrap().is_none());
        assert!(ledger.kimi_detail(key).unwrap().is_none());
    }
}
