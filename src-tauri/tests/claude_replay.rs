use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    catalog::{Catalog, CatalogEntry, Layer, Rule},
    claude::{Evidence, Input, Progress, Stage, Stamp, replay_file},
    ledger::{Ledger, Row},
    pricing::Tokens,
};
use serde::Deserialize;

const SOURCE: &str = "claude";
const INCREMENTAL: &str = "incremental";
const RESCAN: &str = "rescan";
const MODEL: &str = "fixture-model";
const FIXTURE_MS: i64 = 1_735_689_600_000;
const CATALOG_VERSION: &str = "claude-fixture-rates";

fn fixture_catalog() -> Catalog {
    Catalog {
        version: CATALOG_VERSION.into(),
        entries: vec![CatalogEntry {
            layer: Layer::Builtin,
            source: SOURCE.into(),
            model: MODEL.into(),
            rule: Rule::Rates(["2", "0.2", "2.5", "10"].map(str::to_owned)),
        }],
        ..Catalog::default()
    }
}

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let root = base.join(format!(
                "claude-replay-{}-{}",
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

    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).expect("open isolated SQLite ledger")
    }

    fn file_root(&self, file: &str) -> PathBuf {
        // The proof's approved root does not contain the earlier fragment.
        self.0.join(format!("source-{file}"))
    }

    fn append_file(&self, file: &str) -> fs::File {
        let root = self.file_root(file);
        fs::create_dir_all(&root).unwrap();
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join(file))
            .unwrap()
    }

    fn replay(
        &self,
        file: &str,
        stream: &str,
        evidence: impl FnMut(u64) -> Option<Evidence>,
    ) -> Progress {
        replay_file(
            &self.open(),
            Input {
                root: &self.file_root(file),
                relative_jsonl: Path::new(file),
                stream,
            },
            evidence,
        )
        .unwrap_or_else(|error| panic!("replay {stream}: {error}"))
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
    evidence: FixtureEvidence,
    runs: Vec<Run>,
    expected: FinalOracle,
}

impl Scenario {
    fn load() -> Self {
        let scenario: Self = serde_json::from_str(include_str!("fixtures/claude/scenario.json"))
            .expect("synthetic Claude scenario");
        assert!(scenario.synthetic);
        assert_eq!(scenario.source, SOURCE);
        assert_eq!(scenario.runs.len(), 2);
        for link in &scenario.evidence.associations {
            assert_eq!(link.match_field, "requestId");
            assert_eq!(link.key_field, "message.id");
        }
        scenario
    }
}

#[derive(Deserialize)]
struct Run {
    id: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    read: Option<Delivery>,
    #[serde(default)]
    restart: bool,
    #[serde(default)]
    rescan: bool,
    expect: Option<Checkpoint>,
}

#[derive(Deserialize)]
struct Delivery {
    file: String,
    lines: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Checkpoint {
    event_count: usize,
    pending: Vec<String>,
    #[serde(default)]
    events: Vec<ExpectedEvent>,
    total_output_tokens: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalOracle {
    events: Vec<ExpectedEvent>,
    total_output_tokens: u64,
    pending: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpectedEvent {
    key: String,
    #[serde(flatten)]
    source_stamp: FixtureStamp,
    new_input_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl ExpectedEvent {
    fn check(&self, actual: &ObservedEvent, point: &str) {
        assert_eq!(
            actual.stamp,
            self.source_stamp.stamp(),
            "{point}: source stamp for {}",
            self.key
        );
        assert_eq!(
            actual.row.tokens,
            Tokens {
                new_input: self.new_input_tokens,
                cache_read: self.cache_read_tokens,
                cache_write: self.cache_write_tokens,
                output: self.output_tokens,
                total_input: None,
            },
            "{point}: token buckets for {}",
            self.key
        );
        if [
            self.new_input_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
            self.output_tokens,
        ]
        .into_iter()
        .all(|bucket| bucket.is_some())
        {
            // Only the cache-only fixture reports all four buckets; 8 * $0.2 / 1M.
            let charge = actual
                .row
                .charge
                .as_ref()
                .expect("explicit zero is known usage");
            assert_eq!(
                charge.components,
                ["0", "0.0000016", "0", "0"],
                "{point}: bucket prices"
            );
            assert_eq!(charge.total, "0.0000016", "{point}: cache-only charge");
            assert_eq!(
                actual
                    .row
                    .price
                    .as_ref()
                    .map(|price| price.version.as_str()),
                Some(CATALOG_VERSION)
            );
        } else {
            assert_eq!(
                actual.row.charge, None,
                "{point}: unknown usage cannot be estimated for {}",
                self.key
            );
        }
    }
}

#[derive(Deserialize)]
struct FixtureStamp {
    stage: FixtureStage,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum FixtureStage {
    Partial,
    Terminal,
}

impl FixtureStamp {
    fn stamp(&self) -> Stamp {
        Stamp {
            stage: match self.stage {
                FixtureStage::Partial => Stage::Partial,
                FixtureStage::Terminal => Stage::Terminal,
            },
            revision: self.revision,
        }
    }
}

#[derive(Deserialize)]
struct FixtureEvidence {
    revisions: Vec<RevisionAt>,
    associations: Vec<Association>,
}

impl FixtureEvidence {
    fn at(&self, file: &str, line: usize) -> Option<Evidence> {
        if let Some(link) = self
            .associations
            .iter()
            .find(|link| link.proof.is(file, line))
        {
            return Some(Evidence::Proof {
                association: link.id.clone(),
            });
        }
        let revision = self.revisions.iter().find(|rev| rev.at.is(file, line))?;
        Some(Evidence::Snapshot {
            stamp: revision.source_stamp.stamp(),
            association: self
                .associations
                .iter()
                .find(|link| link.fragment.is(file, line))
                .map(|link| link.id.clone()),
        })
    }
}

#[derive(Deserialize)]
struct RevisionAt {
    #[serde(flatten)]
    at: LineRef,
    #[serde(flatten)]
    source_stamp: FixtureStamp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Association {
    id: String,
    fragment: LineRef,
    proof: LineRef,
    match_field: String,
    key_field: String,
}

#[derive(Deserialize)]
struct LineRef {
    file: String,
    line: usize,
}

impl LineRef {
    fn is(&self, file: &str, line: usize) -> bool {
        self.file == file && self.line == line
    }
}

struct FixtureFile<'a> {
    name: &'a str,
    records: Vec<&'static [u8]>,
    offsets: Vec<u64>,
    through: u64,
    rescanned: bool,
}

impl<'a> FixtureFile<'a> {
    fn new(name: &'a str) -> Self {
        let bytes: &[u8] = match name {
            "snapshots.jsonl" => include_bytes!("fixtures/claude/snapshots.jsonl"),
            "partial.jsonl" => include_bytes!("fixtures/claude/partial.jsonl"),
            "late-evidence.jsonl" => include_bytes!("fixtures/claude/late-evidence.jsonl"),
            _ => panic!("unlisted Claude fixture: {name}"),
        };
        assert_eq!(bytes.last(), Some(&b'\n'), "fixture records are complete");
        Self {
            name,
            records: bytes.split_inclusive(|&byte| byte == b'\n').collect(),
            offsets: Vec::new(),
            through: 0,
            rescanned: false,
        }
    }

    fn stream(&self, generation: &str) -> String {
        format!("{generation}:{}", self.name)
    }

    fn append(&mut self, sandbox: &Sandbox, lines: &[usize]) -> Range<usize> {
        let first = self.offsets.len();
        let mut file = sandbox.append_file(self.name);
        assert_eq!(file.metadata().unwrap().len(), self.through);
        for &line in lines {
            assert_eq!(line, self.offsets.len() + 1, "append in file order");
            let record = self.records[line - 1];
            file.write_all(record).unwrap();
            self.offsets.push(self.through);
            self.through += record.len() as u64;
        }
        first..self.offsets.len()
    }

    fn replay(
        &self,
        sandbox: &Sandbox,
        generation: &str,
        lines: Range<usize>,
        evidence: &FixtureEvidence,
    ) {
        let stream = self.stream(generation);
        let mut unread = lines.clone();
        let progress = sandbox.replay(self.name, &stream, |offset| {
            let line = self
                .offsets
                .binary_search(&offset)
                .expect("evidence requires the start byte of a delivered line");
            assert_eq!(
                Some(line),
                unread.next(),
                "{stream}: read start byte {offset}"
            );
            evidence.at(self.name, line + 1)
        });
        assert!(
            unread.is_empty(),
            "{stream}: skipped evidence at {unread:?}"
        );
        assert_eq!(
            progress,
            Progress {
                from: self.offsets[lines.start],
                through: self.offsets.get(lines.end).copied().unwrap_or(self.through),
                complete_lines: lines.len(),
                partial_tail: false,
            },
            "{stream}: read progress"
        );
    }
}

#[derive(Debug, Eq, PartialEq)]
struct ObservedEvent {
    row: Row,
    stamp: Stamp,
}

#[derive(Debug, Eq, PartialEq)]
struct History {
    events: BTreeMap<String, ObservedEvent>,
    pending_count: usize,
    revision: u64,
}

impl History {
    fn check_events(&self, expected: &[ExpectedEvent], point: &str) {
        for event in expected {
            let actual = self
                .events
                .get(&event.key)
                .unwrap_or_else(|| panic!("{point}: missing {}", event.key));
            event.check(actual, point);
        }
    }

    fn known_output(&self) -> u64 {
        self.events
            .values()
            .filter_map(|event| event.row.tokens.output)
            .sum()
    }
}

fn reopen(
    sandbox: &Sandbox,
    files: &[FixtureFile<'_>],
    oracle: &FinalOracle,
    point: &str,
) -> History {
    let ledger = sandbox.open();
    for file in files {
        for (generation, through) in [
            (INCREMENTAL, file.through),
            (RESCAN, if file.rescanned { file.through } else { 0 }),
        ] {
            assert_eq!(
                ledger.cursor(SOURCE, &file.stream(generation)).unwrap(),
                through,
                "{point}: persisted {generation} cursor for {}",
                file.name
            );
        }
    }
    let history = ledger.events_between(i64::MIN, i64::MAX).unwrap();
    let mut events = BTreeMap::new();
    for expected in &oracle.events {
        let key = &expected.key;
        let row = ledger.get(SOURCE, key).unwrap();
        assert_eq!(
            row.as_ref(),
            history.iter().find(|row| &row.key == key),
            "{point}: get and history disagree for {key}"
        );
        let stamp = ledger.claude_stamp(key).unwrap();
        if let Some(row) = row {
            assert_eq!(row.source, SOURCE, "{point}: source identity for {key}");
            assert_eq!(
                row.raw_model.as_deref(),
                Some(MODEL),
                "{point}: model for {key}"
            );
            assert_eq!(
                row.occurred_at_ms,
                Some(FIXTURE_MS),
                "{point}: event time for {key}"
            );
            events.insert(
                key.clone(),
                ObservedEvent {
                    row,
                    stamp: stamp.unwrap_or_else(|| panic!("{point}: no source stamp for {key}")),
                },
            );
        } else {
            assert_eq!(stamp, None, "{point}: absent row {key} has a stamp");
        }
    }
    assert_eq!(
        events.len(),
        history.len(),
        "{point}: unexpected history row"
    );
    History {
        events,
        pending_count: ledger.claude_pending_count().unwrap(),
        revision: ledger.historical_revision().unwrap(),
    }
}

impl Checkpoint {
    fn check(&self, before: &History, after: &History, point: &str) {
        assert_eq!(after.events.len(), self.event_count, "{point}: event count");
        assert_eq!(
            after.pending_count,
            self.pending.len(),
            "{point}: pending count"
        );
        after.check_events(&self.events, point);
        if let Some(total) = self.total_output_tokens {
            assert_eq!(after.known_output(), total, "{point}: known output");
        }
        for (key, observed) in &after.events {
            if !self.events.iter().any(|event| &event.key == key) {
                assert_eq!(
                    Some(observed),
                    before.events.get(key),
                    "{point}: unexpected change to {key}"
                );
            }
        }
        let mut corrected = false;
        for (key, previous) in &before.events {
            let observed = after
                .events
                .get(key)
                .unwrap_or_else(|| panic!("{point}: prior row {key} disappeared"));
            assert_eq!(
                observed.row.first_ingest_seq, previous.row.first_ingest_seq,
                "{point}: first booking for {key}"
            );
            if observed.row.tokens == previous.row.tokens {
                assert_eq!(
                    observed.row, previous.row,
                    "{point}: unchanged projection for {key}"
                );
            } else {
                assert!(
                    observed.row.revision > previous.row.revision,
                    "{point}: local projection revision for {key}"
                );
                corrected = true;
            }
        }
        assert_eq!(
            after.revision,
            before.revision + u64::from(corrected),
            "{point}: history revision"
        );
    }
}

fn replay_run(run_id: &str) {
    let scenario = Scenario::load();
    let oracle = &scenario.expected;
    let run = scenario
        .runs
        .iter()
        .find(|run| run.id == run_id)
        .expect("fixture run");
    let sandbox = Sandbox::new();
    sandbox.open().activate_catalog(&fixture_catalog()).unwrap();
    let mut files: Vec<_> = scenario
        .files
        .iter()
        .map(|name| FixtureFile::new(name))
        .collect();
    let mut before = reopen(&sandbox, &files, oracle, run_id);
    let mut restarted = false;
    for (index, step) in run.steps.iter().enumerate() {
        let point = format!("{run_id} step {}", index + 1);
        match (&step.read, step.restart, step.rescan) {
            (Some(read), false, false) => {
                let file = files
                    .iter_mut()
                    .find(|file| file.name == read.file)
                    .expect("delivery belongs to a scenario file");
                let lines = file.append(&sandbox, &read.lines);
                file.replay(&sandbox, INCREMENTAL, lines, &scenario.evidence);
            }
            (None, true, false) => restarted = true,
            (None, false, true) => {
                assert!(
                    step.expect.is_none(),
                    "{point}: rescan uses the unchanged oracle"
                );
                for index in 0..files.len() {
                    let file = &mut files[index];
                    assert!(!file.rescanned);
                    assert_eq!(
                        file.offsets.len(),
                        file.records.len(),
                        "{point}: all lines delivered"
                    );
                    let point = format!("{point}, rescan {}", file.name);
                    file.replay(&sandbox, RESCAN, 0..file.offsets.len(), &scenario.evidence);
                    file.rescanned = true;
                    let after = reopen(&sandbox, &files, oracle, &point);
                    assert_eq!(
                        after, before,
                        "{point}: a new stream must not revise history"
                    );
                }
                continue;
            }
            _ => panic!("{point}: expected exactly one action"),
        }
        let after = reopen(&sandbox, &files, oracle, &point);
        step.expect
            .as_ref()
            .expect("step oracle")
            .check(&before, &after, &point);
        if step.restart {
            assert_eq!(
                after, before,
                "{point}: reopening without reading preserves history"
            );
        }
        before = after;
    }
    assert!(restarted, "{run_id}: scenario exercises restart");
    assert_eq!(files.len(), 3);
    assert!(
        files.iter().all(|file| file.rescanned),
        "{run_id}: all files rescanned"
    );
    assert_eq!(
        before.events.len(),
        oracle.events.len(),
        "{run_id}: final event set"
    );
    before.check_events(&oracle.events, run_id);
    assert_eq!(
        before.known_output(),
        oracle.total_output_tokens,
        "{run_id}: final known output"
    );
    assert_eq!(
        before.pending_count,
        oracle.pending.len(),
        "{run_id}: final pending count"
    );
}

#[test]
fn partial_first_recovers_pending_usage_by_reading_only_the_later_proof() {
    replay_run("partial-first");
}

#[test]
fn terminal_first_accepts_late_input_fields_without_regressing_output() {
    replay_run("terminal-first");
}

#[test]
fn newer_terminal_zero_corrects_an_older_positive_without_inventing_a_time() {
    const FILE: &str = "terminal-zero.jsonl";
    const STREAM: &str = "terminal-zero";
    const KEY: &str = "msg_fixture_zero_control";
    const POSITIVE: &[u8] = br#"{"type":"assistant","message":{"id":"msg_fixture_zero_control","usage":{"output_tokens":9}}}
"#;
    const ZERO: &[u8] = br#"{"type":"assistant","message":{"id":"msg_fixture_zero_control","usage":{"output_tokens":0}}}"#;

    let sandbox = Sandbox::new();
    let append = |bytes: &[u8]| {
        let mut file = sandbox.append_file(FILE);
        let from = file.metadata().unwrap().len();
        file.write_all(bytes).unwrap();
        from..file.metadata().unwrap().len()
    };
    let stamp = |revision| Stamp {
        stage: Stage::Terminal,
        revision,
    };
    let replay = |bytes: Range<u64>, revision| {
        let mut called = false;
        let progress = sandbox.replay(FILE, STREAM, |offset| {
            assert!(!called, "evidence is requested once per complete line");
            called = true;
            assert_eq!(offset, bytes.start);
            Some(Evidence::Snapshot {
                stamp: stamp(revision),
                association: None,
            })
        });
        assert!(called, "a complete terminal line requests evidence");
        assert_eq!(
            progress,
            Progress {
                from: bytes.start,
                through: bytes.end,
                complete_lines: 1,
                partial_tail: false,
            }
        );
    };
    let read_back = |through, revision| {
        let ledger = sandbox.open();
        let row = ledger.get(SOURCE, KEY).unwrap().expect("terminal message");
        assert_eq!(row.occurred_at_ms, None, "wire did not report a time");
        assert_eq!(ledger.cursor(SOURCE, STREAM).unwrap(), through);
        assert_eq!(ledger.claude_stamp(KEY).unwrap(), Some(stamp(revision)));
        assert_eq!(ledger.claude_pending_count().unwrap(), 0);
        (row, ledger.historical_revision().unwrap())
    };

    let positive = append(POSITIVE);
    let positive_end = positive.end;
    replay(positive, 11);
    let (before, revision) = read_back(positive_end, 11);
    assert_eq!(before.tokens.output, Some(9));

    let torn = append(ZERO);
    assert_eq!(torn.start, positive_end);
    assert_eq!(
        sandbox.replay(FILE, STREAM, |_| panic!("no evidence before the newline")),
        Progress {
            from: positive_end,
            through: positive_end,
            complete_lines: 0,
            partial_tail: true,
        }
    );
    let (after_torn, torn_revision) = read_back(positive_end, 11);
    assert_eq!((&after_torn, torn_revision), (&before, revision));

    let end = append(b"\n").end;
    replay(torn.start..end, 29);
    let (corrected, history_revision) = read_back(end, 29);
    assert_eq!(corrected.tokens.output, Some(0));
    assert_eq!(corrected.first_ingest_seq, before.first_ingest_seq);
    assert!(corrected.revision > before.revision);
    assert_eq!(history_revision, revision + 1);

    let stale = append(POSITIVE);
    let stale_end = stale.end;
    replay(stale, 12);
    let (after_stale, after_stale_revision) = read_back(stale_end, 29);
    assert_eq!(&after_stale, &corrected);
    assert_eq!(after_stale_revision, history_revision);

    let same = append(ZERO);
    let same_end = append(b"\n").end;
    replay(same.start..same_end, 80);
    assert_eq!(
        read_back(same_end, 80),
        (corrected, history_revision),
        "a newer source stamp without a projection change must not revise history"
    );
}
