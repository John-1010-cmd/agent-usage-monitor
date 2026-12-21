#![cfg(unix)]

use agent_usage_monitor::{
    kimi::{Binding, Identity, WireInput},
    ledger::Ledger,
    preview,
    sync::{Failure, Outcome, SelectedFile, sync_once},
};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    ops::ControlFlow::Continue,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::Instant,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("wire-read-{}-{label}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn a_hard_link_added_after_preview_blocks_confirmation_and_incremental_sync() {
    let fixture = Fixture::new("link");
    let db = Ledger::open(fixture.0.join("usage.sqlite3")).unwrap();
    let path = fixture.0.join("wire.jsonl");
    let select = || {
        SelectedFile::kimi(
            WireInput {
                sessions_root: &fixture.0,
                relative_wire: Path::new("wire.jsonl"),
                stream: "link",
            },
            |_, _| None,
        )
    };
    let line = b"{\"type\":\"ignored\"}\n";
    fs::write(&path, line).unwrap();
    assert_eq!(sync_once(&db, &mut [select()]).kimi.confirmed_lines(), 1);
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(line)
        .unwrap();
    let plan = preview::file(&db, select()).unwrap();
    let alias = fixture.0.join("alias");
    fs::hard_link(&path, &alias).unwrap();
    assert_eq!(plan.confirm().unwrap_err(), Failure::InvalidSelection);
    assert_eq!(
        preview::scan(&db, select(), |_| Continue(())).unwrap_err(),
        Failure::InvalidSelection
    );
    assert_eq!(
        sync_once(&db, &mut [select()]).kimi.files[0].outcome,
        Outcome::Failed(Failure::InvalidSelection)
    );
    assert_eq!(db.cursor("kimi", "link").unwrap(), line.len() as u64);
    fs::remove_file(alias).unwrap();
    assert_eq!(sync_once(&db, &mut [select()]).kimi.confirmed_lines(), 1);
}

#[test]
fn replacing_an_explicit_root_ancestor_with_a_link_invalidates_the_plan() {
    use agent_usage_monitor::codex;

    let fixture = Fixture::new("ancestor");
    let db = Ledger::open(fixture.0.join("usage.sqlite3")).unwrap();
    let home = fixture.0.join("approved");
    let root = home.join("sessions");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("rollout-test.jsonl"),
        b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"test\"}}\n",
    )
    .unwrap();
    let select = || {
        SelectedFile::codex(
            codex::Input {
                root: &root,
                relative_jsonl: Path::new("rollout-test.jsonl"),
                stream: "ancestor",
            },
            |_| None,
        )
    };
    let plan = preview::file(&db, select()).unwrap();
    let moved = fixture.0.join("moved");
    fs::rename(&home, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &home).unwrap();
    assert_eq!(plan.confirm().unwrap_err(), Failure::InvalidSelection);
    assert_eq!(
        sync_once(&db, &mut [select()]).codex.files[0].outcome,
        Outcome::Failed(Failure::InvalidSelection)
    );
    assert_eq!(db.cursor("codex", "ancestor").unwrap(), 0);
}

#[test]
fn synthetic_prefix_recheck() {
    use std::os::unix::fs::FileExt;

    let mib: u64 = std::env::var("AUM_WIRE_PREFIX_MIB")
        .map(|s| s.parse().unwrap())
        .unwrap_or(1);
    assert!((1..=64).contains(&mib));
    let repeat = std::env::var("AUM_WIRE_PROFILE").as_deref() == Ok("1");
    let fixture = Fixture::new("prefix");
    let db_path = fixture.0.join("usage.sqlite3");
    let path = fixture.0.join("wire.jsonl");
    let select = || {
        SelectedFile::kimi(
            WireInput {
                sessions_root: &fixture.0,
                relative_wire: Path::new("wire.jsonl"),
                stream: "prefix",
            },
            |_, _| None,
        )
    };

    // One oversized, quarantined line sets up a real checkpoint in one batch.
    // The timed calls only recheck that prefix, with either zero or one new line.
    let mut file = fs::File::create(&path).unwrap();
    let block = [b' '; 64 * 1024];
    for _ in 0..mib * 16 {
        file.write_all(&block).unwrap();
    }
    file.write_all(b"\n").unwrap();
    let mut cursor = (mib << 20) + 1;
    let first = sync_once(&Ledger::open(&db_path).unwrap(), &mut [select()]);
    assert_eq!(first.kimi.files[0].flagged_lines, 1);
    assert_eq!(first.kimi.files[0].through, Some(cursor));
    let db = Ledger::open(&db_path).unwrap();
    let line = b"{\"type\":\"ignored\"}\n";
    let mut samples = [Vec::new(), Vec::new()];
    for round in 0..if repeat { 8 } else { 1 } {
        for (added, timings) in samples.iter_mut().enumerate() {
            if added == 1 {
                file.write_all(line).unwrap();
                cursor += line.len() as u64;
            }
            let started = Instant::now();
            let report = sync_once(&db, &mut [select()]).kimi;
            let us = started.elapsed().as_micros();
            assert_eq!(report.files[0].outcome, Outcome::ReadThrough);
            assert_eq!(report.files[0].through, Some(cursor));
            assert_eq!(report.confirmed_lines(), added as u128);
            assert_eq!(report.files[0].flagged_lines, 0);
            if !repeat || round != 0 {
                timings.push(us);
            }
        }
    }
    for (added, mut values) in samples.into_iter().enumerate() {
        values.sort_unstable();
        let median = values[values.len() / 2];
        println!("prefix_mib={mib} new_lines={added} median_us={median} samples_us={values:?}");
    }

    // The middle of the discarded line must remain protected even as the file grows.
    let mtime = file.metadata().unwrap().modified().unwrap();
    file.write_all_at(b"!", (mib << 19) + 17).unwrap();
    file.write_all(line).unwrap();
    file.set_modified(mtime).unwrap();
    let retry = sync_once(&db, &mut [select()]);
    assert_eq!(
        retry.kimi.files[0].outcome,
        Outcome::Failed(Failure::FileChanged)
    );
    assert_eq!(db.cursor("kimi", "prefix").unwrap(), cursor);
}

fn sample(index: usize) -> [u128; 3] {
    let fixture = Fixture::new(&index.to_string());
    let db = Ledger::open(fixture.0.join("usage.sqlite3")).unwrap();
    let path = fixture.0.join("wire.jsonl");
    let select = || {
        SelectedFile::kimi(
            WireInput {
                sessions_root: &fixture.0,
                relative_wire: Path::new("wire.jsonl"),
                stream: "profile",
            },
            |offset, _| {
                Some(Binding::Independent(Identity {
                    key: format!("step-{offset}"),
                    session: "synthetic".into(),
                    agent: None,
                    parent_agent: None,
                }))
            },
        )
    };
    let step = include_str!("fixtures/ac1-01/wire.jsonl")
        .lines()
        .nth(1)
        .unwrap();
    let ignored = r#"{"type":"ignored"}"#;
    let prefix = format!("{ignored:<2047}\n").repeat(512);
    fs::write(&path, &prefix).unwrap();
    assert_eq!(sync_once(&db, &mut [select()]).kimi.confirmed_lines(), 512);

    // Alternating LF and CRLF lines; the final CR has no LF yet.
    let pair = format!("{ignored:<2048}\n{ignored:<2045}\r\n");
    let block = format!("{}{ignored:<2048}\n{step:<2045}\r\n", pair.repeat(31));
    let append = block.repeat(32);
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(append.as_bytes()).unwrap();
    file.write_all(step.as_bytes()).unwrap();
    file.write_all(b"\r").unwrap();
    drop(file);

    let mut batches = 0;
    let start = Instant::now();
    let scan = preview::scan(&db, select(), |_| {
        batches += 1;
        Continue(())
    })
    .unwrap();
    let scan_us = start.elapsed().as_micros();
    assert_eq!(scan.outcome, Outcome::AwaitingLine);
    assert_eq!(batches, 9);
    assert_eq!(scan.progress.start, 1 << 20);
    assert_eq!(scan.progress.through, 5 << 20);
    assert_eq!(scan.progress.complete_lines, 2048);
    assert_eq!(scan.added.records, 32);
    assert_eq!(scan.added.known_tokens, Some(3840));
    assert_eq!(db.cursor("kimi", "profile").unwrap(), 1 << 20);

    let start = Instant::now();
    let sync = sync_once(&db, &mut [select()]);
    let sync_us = start.elapsed().as_micros();
    assert_eq!(sync.kimi.files[0].outcome, Outcome::AwaitingLine);
    assert_eq!(sync.kimi.confirmed_bytes(), 4 << 20);
    assert_eq!(sync.kimi.effects(), scan.effects);
    let start = Instant::now();
    let retry = sync_once(&db, &mut [select()]);
    let retry_us = start.elapsed().as_micros();
    assert_eq!(retry.kimi.files[0].outcome, Outcome::AwaitingLine);
    assert_eq!(retry.kimi.confirmed_bytes(), 0);

    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let mut file = OpenOptions::new().write(true).open(&path).unwrap();
    file.write_all(b"!").unwrap();
    file.set_modified(modified).unwrap();
    drop(file);
    assert_eq!(
        preview::scan(&db, select(), |_| Continue(())).unwrap_err(),
        Failure::FileChanged
    );
    assert_eq!(
        sync_once(&db, &mut [select()]).kimi.files[0].outcome,
        Outcome::Failed(Failure::FileChanged)
    );
    assert_eq!(db.cursor("kimi", "profile").unwrap(), 5 << 20);
    [scan_us, sync_us, retry_us]
}

#[test]
fn synthetic_large_append() {
    let repeat = std::env::var("AUM_WIRE_PROFILE").as_deref() == Ok("1");
    let mut samples = [Vec::new(), Vec::new(), Vec::new()];
    for index in 0..if repeat { 8 } else { 1 } {
        let timings = sample(index);
        if !repeat || index != 0 {
            for (values, us) in samples.iter_mut().zip(timings) {
                values.push(us);
            }
        }
    }
    for (label, values) in ["preview", "sync", "retry"].into_iter().zip(&mut samples) {
        values.sort_unstable();
        let median = values[values.len() / 2];
        println!("{label} median_us={median} samples_us={values:?}");
    }
    if repeat && let Ok(budget) = std::env::var("AUM_WIRE_PREVIEW_US") {
        let preview = &samples[0];
        assert!(preview[preview.len() / 2] <= budget.parse::<u128>().unwrap());
    }
}
