#![cfg(unix)]

use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor as app;
use app::{
    claude::{Stage, Stamp},
    kimi::Progress,
    ledger::{Ledger, Row},
    pricing::Tokens,
};
#[path = "support/ac1_inputs.rs"]
mod inputs;
use inputs::File::{self, Claude, Codex, Kimi, Proof};
#[path = "ingest_schedules/byte_edges.rs"]
mod byte_edges;

const ALL: [File; 4] = [Kimi, Codex, Claude, Proof];
const LIVE: &str = "follow";

struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let path = base.join(format!(
                "ac1-schedules-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let run = Self(path);
                    run.open().activate_catalog(&inputs::catalog()).unwrap();
                    assert!(run.rows().is_empty());
                    return run;
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create isolated replay: {e}"),
            }
        }
    }
    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }
    fn rows(&self) -> Vec<Row> {
        self.open().events_between(i64::MIN, i64::MAX).unwrap()
    }
    fn publish(&self, file: File, through: usize) {
        let mut out = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join(file.name()))
            .unwrap();
        let start = out.metadata().unwrap().len() as usize;
        out.write_all(&file.text().as_bytes()[start..file.end(through)])
            .unwrap();
    }
    fn scan(&self, file: File, stream: &str, from: usize, through: usize) {
        let stream = format!("{stream}-{}", file.name());
        let progress = file.read(&self.open(), &self.0, &stream).unwrap();
        assert_eq!(
            progress,
            Progress {
                from: file.end(from) as u64,
                through: file.end(through) as u64,
                complete_lines: through - from,
                partial_tail: false
            },
            "{file:?}/{stream}"
        );
        assert_eq!(
            self.open().cursor(file.source(), &stream).unwrap(),
            progress.through
        );
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn full_scan() -> Run {
    let run = Run::new();
    for f in ALL {
        run.publish(f, f.text().lines().count());
    }
    for f in [Kimi, Codex, Proof, Claude] {
        run.scan(f, LIVE, 0, f.text().lines().count());
    }
    run
}

fn follow_lines() -> Run {
    let run = Run::new();
    for f in ALL {
        for line in 1..=f.text().lines().count() {
            run.publish(f, line);
            run.scan(f, LIVE, line - 1, line);
        }
    }
    run
}

fn check_final(run: &Run) {
    let ledger = run.open();
    let rows = run.rows();
    assert_eq!(rows.len(), 6);
    let merged = Tokens {
        new_input: Some(10),
        cache_read: Some(8),
        output: Some(7),
        ..Tokens::default()
    };
    let complete = |read, output| Tokens {
        new_input: Some(0),
        cache_read: Some(read),
        cache_write: Some(0),
        output: Some(output),
        total_input: None,
    };
    for (source, key, tokens, amount, time) in [
        (
            "kimi",
            "step-a",
            complete(0, 120),
            Some("0.0012"),
            1_735_689_603_000,
        ),
        (
            "kimi",
            "step-b",
            complete(0, 80),
            Some("0.0008"),
            1_735_689_603_000,
        ),
        (
            "codex",
            "synthetic-response-c",
            Tokens {
                output: Some(90),
                ..Tokens::default()
            },
            None,
            1_735_689_603_000,
        ),
        (
            "claude",
            "msg_fixture_cache",
            complete(8, 0),
            Some("0.0000016"),
            1_735_689_600_000,
        ),
        (
            "claude",
            "msg_fixture_merge",
            merged.clone(),
            None,
            1_735_689_600_000,
        ),
        (
            "claude",
            "msg_fixture_independent",
            merged,
            None,
            1_735_689_600_000,
        ),
    ] {
        let row = ledger.get(source, key).unwrap().unwrap();
        assert!(rows.contains(&row));
        assert_eq!(row.occurred_at_ms, Some(time));
        assert_eq!(row.raw_model.as_deref(), Some("fixture-model"));
        assert_eq!(row.tokens, tokens);
        assert_eq!(row.charge.as_ref().map(|c| c.total.as_str()), amount);
        let audit = row.pricing_audit.unwrap();
        assert_eq!(audit.catalog_version, "crash-fixture-v1");
        assert_eq!(audit.frozen, amount.is_some());
        let (session, response) = match source {
            "kimi" => (Some("synthetic-kimi-session"), Some(key)),
            "codex" => (Some("synthetic-crash-thread"), Some(key)),
            _ => (None, None),
        };
        assert_eq!(
            (row.session.as_deref(), row.response.as_deref()),
            (session, response)
        );
    }
    for (key, child) in [("step-a", "child-a"), ("step-b", "child-b")] {
        let detail = ledger.kimi_detail(key).unwrap().unwrap();
        assert_eq!(detail.agent.as_deref(), Some(child));
        assert_eq!(detail.parent_agent.as_deref(), Some("parent"));
    }
    assert!(ledger.get("kimi", "fallback").unwrap().is_none());
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 1);
    assert_eq!(ledger.baseline("codex", "cumulative").unwrap(), Some(90));
    assert!(ledger.get("codex", "paired-count").unwrap().is_none());
    assert!(ledger.pending("codex", "paired-count").unwrap().is_none());
    assert_eq!(ledger.claude_pending_count().unwrap(), 0);
    assert_eq!(
        ledger.claude_stamp("msg_fixture_merge").unwrap(),
        Some(Stamp {
            stage: Stage::Terminal,
            revision: 3
        })
    );
    for key in ["msg_fixture_cache", "msg_fixture_independent"] {
        assert_eq!(
            ledger.claude_stamp(key).unwrap(),
            Some(Stamp {
                stage: Stage::Terminal,
                revision: 1
            })
        );
    }
    use app::{
        dashboard::{Mode, Reply, Request, Source, Summary},
        dashboard_data::DashboardData,
    };
    let data = DashboardData::new(run.0.join("usage.sqlite3"));
    let Reply::Ready { data: page, .. } = data
        .read(&Request {
            mode: Mode::Local,
            source: Source::All,
            page: 1,
            snapshot: None,
        })
        .unwrap()
    else {
        panic!("missing persisted history");
    };
    assert_eq!(
        page.summary,
        Summary {
            records: 3,
            known_tokens: "290".into(),
            incomplete_token_records: 1,
            known_cost_usd: Some("0.002".into()),
            priced_records: 2
        }
    );
}

fn same_accounting(reference: &Run, actual: &Run) {
    check_final(reference);
    check_final(actual);
    fn accounting(row: &Row) -> impl PartialEq + std::fmt::Debug + '_ {
        // First insertion and local corrections depend on delivery order, not billing.
        let Row {
            source,
            key,
            revision: _,
            occurred_at_ms,
            session,
            response,
            raw_model,
            tokens,
            price,
            charge,
            first_ingest_seq: _,
            pricing_audit,
        } = row;
        (
            source,
            key,
            occurred_at_ms,
            session,
            response,
            raw_model,
            tokens,
            price,
            charge,
            pricing_audit,
        )
    }
    let expected = reference.rows();
    let observed = actual.rows();
    assert_eq!(
        observed.iter().map(accounting).collect::<Vec<_>>(),
        expected.iter().map(accounting).collect::<Vec<_>>()
    );
}

#[test]
fn full_files_and_single_line_appends_settle_the_same_six_records() {
    same_accounting(&full_scan(), &follow_lines());
}

fn check_cut(run: &Run, terminals: bool) {
    let db = run.open();
    assert_eq!(
        db.get("kimi", "fallback").unwrap().map(|r| r.tokens.output),
        (!terminals).then_some(Some(200))
    );
    for (key, out) in [("step-a", 120), ("step-b", 80)] {
        assert_eq!(
            db.get("kimi", key).unwrap().map(|r| r.tokens.output),
            terminals.then_some(Some(out))
        );
    }
    assert_eq!(db.kimi_deferred_count().unwrap(), 0);
    assert_eq!(db.baseline("codex", "cumulative").unwrap(), None);
    let pair = db.pending("codex", "paired-count").unwrap();
    assert_eq!(
        pair.as_ref()
            .map(|p| (p.cumulative_output, p.dependency_key.as_str())),
        (!terminals).then_some((90, "synthetic-response-c"))
    );
    assert_eq!(
        db.get("codex", "synthetic-response-c")
            .unwrap()
            .map(|r| r.tokens.output),
        terminals.then_some(Some(90))
    );
    assert_eq!(db.claude_pending_count().unwrap(), 1);
    assert!(
        db.get("claude", "msg_fixture_independent")
            .unwrap()
            .is_none()
    );
    let partial = db.get("claude", "msg_fixture_merge").unwrap().unwrap();
    assert_eq!(
        partial.tokens,
        Tokens {
            new_input: Some(10),
            cache_read: Some(8),
            output: terminals.then_some(7),
            ..Tokens::default()
        }
    );
}

#[derive(Debug, PartialEq, Eq)]
struct Stored {
    rows: Vec<Row>,
    history: u64,
    kimi_pending: usize,
    codex_pair: Option<app::ledger::Pending>,
    codex_total: Option<u64>,
    claude_pending: usize,
    main_stamp: Option<Stamp>,
}
impl Run {
    fn stored(&self) -> Stored {
        let db = self.open();
        Stored {
            rows: db.events_between(i64::MIN, i64::MAX).unwrap(),
            history: db.historical_revision().unwrap(),
            kimi_pending: db.kimi_deferred_count().unwrap(),
            codex_pair: db.pending("codex", "paired-count").unwrap(),
            codex_total: db.baseline("codex", "cumulative").unwrap(),
            claude_pending: db.claude_pending_count().unwrap(),
            main_stamp: db.claude_stamp("msg_fixture_merge").unwrap(),
        }
    }
    fn replay(&self, file: File, stream: &str, from: usize, to: usize) {
        let stored = self.stored();
        self.scan(file, stream, from, to);
        assert_eq!(
            self.stored(),
            stored,
            "replay on {file:?}/{stream} changed already seen evidence"
        );
    }
}

fn interleaved() -> Run {
    let run = Run::new();
    let phases = [(Claude, 2, 3, 5), (Codex, 2, 3, 4), (Kimi, 3, 4, 5)];
    for (file, old, _, _) in phases {
        run.publish(file, old);
        run.scan(file, LIVE, 0, old);
    }
    check_cut(&run, false);
    // The sweep overtakes the tailers; the old cursors still point into the same files.
    for (file, _, new, _) in phases {
        run.publish(file, new);
        run.scan(file, "sweep", 0, new);
    }
    check_cut(&run, true);
    for (file, old, new, _) in phases {
        run.replay(file, LIVE, old, new);
    }
    // Now follow discovers the rest first; sweep must not redo the replacement or correction.
    for (file, _, new, last) in phases {
        run.publish(file, last);
        run.scan(file, LIVE, new, last);
        run.replay(file, "sweep", new, last);
        run.replay(file, "from-start", 0, last);
    }
    assert_eq!(run.open().claude_pending_count().unwrap(), 1);
    fs::remove_file(run.0.join(Claude.name())).unwrap();
    run.publish(Proof, 1);
    run.scan(Proof, LIVE, 0, 1);
    assert_eq!(run.open().claude_pending_count().unwrap(), 0);
    run.publish(Proof, 2);
    run.replay(Proof, "sweep", 0, 2);
    run.replay(Proof, LIVE, 1, 2);
    run
}

#[test]
fn overlapping_sweep_and_follow_settle_without_reopening_the_fragment_file() {
    let mixed = interleaved();
    let ledger = mixed.open();
    for file in ALL {
        for reader in [LIVE, "sweep"] {
            assert_eq!(
                ledger
                    .cursor(file.source(), &format!("{reader}-{}", file.name()))
                    .unwrap(),
                file.text().len() as u64,
                "{file:?}: {reader} must actually consume the file"
            );
        }
    }
    assert!(
        !mixed.0.join(Claude.name()).exists(),
        "original fragments must not be available at proof delivery"
    );
    same_accounting(&full_scan(), &mixed);
}
