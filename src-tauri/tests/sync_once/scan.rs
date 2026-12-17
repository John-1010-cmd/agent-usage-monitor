use super::*;
use agent_usage_monitor::{preview, sync::Source};
use std::ops::ControlFlow::{Break, Continue};

fn filler(count: usize) -> String {
    format!(
        "{{\"type\":\"ignored\",\"padding\":\"{}\"}}\n",
        "x".repeat(1024)
    )
    .repeat(count)
}

const NESTED: &str = include_str!("../fixtures/preview/wire.jsonl");

fn worker() -> kimi::nested::Step {
    kimi::nested::Step {
        agent: "worker".into(),
        turn_id: "turn".into(),
        message_id: "msg".into(),
        uuid: "step-a".into(),
    }
}

fn nested(run: &Run, hint_at: u64) -> SelectedFile<'_> {
    use kimi::nested::{Evidence, Profile, TimeUnit};
    SelectedFile::kimi_nested(
        kimi::WireInput {
            sessions_root: &run.0,
            relative_wire: Path::new("wire.jsonl"),
            stream: "loop",
        },
        Profile {
            session: "demo",
            time: TimeUnit::Unknown,
            input_other_is_new: false,
            stream_is_generation: false,
        },
        move |offset| {
            Some(if offset == hint_at {
                Evidence::ModelFor(worker())
            } else {
                Evidence::Independent(worker())
            })
        },
    )
}

const METERS: &str = include_str!("../fixtures/preview/rollout.jsonl");

fn totals(run: &Run) -> SelectedFile<'_> {
    let start = row(METERS, 1).len() as u64;
    SelectedFile::codex(
        codex::Input {
            root: &run.0,
            relative_jsonl: Path::new("rollout.jsonl"),
            stream: "sum",
        },
        move |offset| {
            Some(codex::Binding::Count {
                last: None,
                total: Some(if offset == start {
                    codex::Total::Checkpoint {
                        key: "start".into(),
                    }
                } else {
                    codex::Total::Interval {
                        key: "end".into(),
                        baseline: "start".into(),
                        continuity: codex::Continuity::SameThread,
                        covered_responses: Some(vec![]),
                    }
                }),
            })
        },
    )
}

#[test]
fn synthetic_scan_profile() {
    use sha2::{Digest, Sha256};
    use std::{
        io::{BufWriter, Write},
        time::Instant,
    };

    let mib: u64 = match std::env::var("AUM_SCAN_MIB").as_deref() {
        Ok("8") => 8,
        Ok("64") => 64,
        _ => 1,
    };
    let run = Run::new();
    let mut writer = BufWriter::new(fs::File::create(run.0.join("wire.jsonl")).unwrap());
    let mut hash = Sha256::new();
    let fixed = |raw: &str| format!("{:<1023}\n", raw.trim_end());
    let event = fixed(row(WIRE, 2));
    let other = fixed(r#"{"type":"ignored"}"#);
    let lines = 1024 * mib;
    for index in 0..lines {
        let line = if index % 32 == 0 { &event } else { &other };
        writer.write_all(line.as_bytes()).unwrap();
        hash.update(line.as_bytes());
    }
    writer.flush().unwrap();
    drop(writer);
    let db = run.ledger();
    let input = SelectedFile::kimi(
        kimi::WireInput {
            sessions_root: &run.0,
            relative_wire: Path::new("wire.jsonl"),
            stream: "profile",
        },
        |offset, _| {
            Some(kimi::Binding::Independent(kimi::Identity {
                key: format!("event-{offset}"),
                session: "synthetic".into(),
                agent: None,
                parent_agent: None,
            }))
        },
    );
    let mut batches = 0;
    let mut first = None;
    let start = Instant::now();
    let report = preview::scan(&db, input, |_| {
        first.get_or_insert_with(|| start.elapsed());
        batches += 1;
        Continue(())
    })
    .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(report.progress.horizon, mib * 1024 * 1024);
    assert_eq!(report.progress.complete_lines, lines);
    assert_eq!(report.progress.remaining_bytes(), 0);
    assert_eq!(report.added.records, lines / 32);
    assert_eq!(
        report.added.known_tokens,
        Some(u128::from(lines / 32) * 120)
    );
    assert!(!report.needs_review());
    assert_eq!(db.cursor("kimi", "profile").unwrap(), 0);
    use std::fmt::Write as _;
    let mut digest = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(&mut digest, "{byte:02x}").unwrap();
    }
    println!(
        "synthetic scan: mib={mib} lines={lines} batches={batches} first_us={} total_us={} sha256={digest}",
        first.unwrap().as_micros(),
        elapsed.as_micros(),
    );
}

fn dense(run: &Run, path: &str, ids: std::ops::Range<usize>) {
    use std::io::{BufWriter, Write};
    let mut file = BufWriter::new(fs::File::create(run.0.join(path)).unwrap());
    file.write_all(row(ROLLOUT, 1).as_bytes()).unwrap();
    let event = row(ROLLOUT, 3);
    for n in ids {
        let line = event.replace("synthetic-response-c", &format!("response-{n:0240}"));
        file.write_all(line.as_bytes()).unwrap();
    }
    file.flush().unwrap();
}

#[test]
fn multi_preview_shares_the_storage_limit_across_files_and_never_publishes_a_prefix() {
    let run = Run::new();
    dense(&run, "a.jsonl", 0..9_000);
    dense(&run, "b.jsonl", 9_000..18_000);
    let mut started_second = false;
    let result = preview::scan_files(
        &run.ledger(),
        vec![run.codex("a.jsonl", "a"), run.codex("b.jsonl", "b")],
        |i, _| {
            started_second |= i == 1;
            Continue(())
        },
    );
    assert!(started_second);
    assert_eq!(result.unwrap_err(), Failure::PreviewLimit);
    let db = run.ledger();
    assert_eq!(db.cursor("codex", "a").unwrap(), 0);
    assert_eq!(db.cursor("codex", "b").unwrap(), 0);
    assert_eq!(db.source_revision("codex").unwrap(), 0);
}

#[test]
fn dense_input_hits_the_scratch_limit_without_returning_partial_totals_or_moving_the_cursor() {
    let run = Run::new();
    dense(&run, "dense.jsonl", 0..18_000);
    let db = run.ledger();
    let result = preview::scan(&db, run.codex("dense.jsonl", "dense"), |_| Continue(()));
    assert_eq!(result.err(), Some(Failure::PreviewLimit));
    assert_eq!(db.cursor("codex", "dense").unwrap(), 0);
    assert_eq!(db.source_revision("codex").unwrap(), 0);
    assert!(db.last_sync_success_ms(Source::Codex).unwrap().is_none());
}

#[test]
fn rewriting_an_earlier_segment_or_changing_the_ledger_invalidates_even_a_full_progress_readout() {
    use std::{fs::OpenOptions, io::Write};
    for change_file in [true, false] {
        let run = Run::new();
        run.put("wire.jsonl", &format!("{}{}", row(WIRE, 2), filler(1100)));
        let db = run.ledger();
        let mut last = None;
        let result = preview::scan(&db, run.kimi("wire.jsonl", "large"), |p| {
            if last.is_none() {
                if change_file {
                    OpenOptions::new()
                        .write(true)
                        .open(run.0.join("wire.jsonl"))
                        .unwrap()
                        .write_all(b"!")
                        .unwrap();
                } else {
                    run.put("other.jsonl", &codex_pair());
                    let sync = sync_once(&run.ledger(), &mut [run.codex("other.jsonl", "other")]);
                    assert_eq!(sync.codex.effects().inserted, 1);
                }
            }
            last = Some(p);
            Continue(())
        });
        assert_eq!(
            result.unwrap_err(),
            if change_file {
                Failure::FileChanged
            } else {
                Failure::Conflict
            }
        );
        assert_eq!(db.cursor("kimi", "large").unwrap(), 0);
        assert!(db.get("kimi", "one-kimi").unwrap().is_none());
    }
}

#[test]
fn a_tail_completed_while_scanning_stays_outside_the_frozen_horizon() {
    use std::{fs::OpenOptions, io::Write};
    let run = Run::new();
    let prefix = filler(1050);
    let ending = row(WIRE, 2).trim_end();
    let raw = format!("{prefix}{ending}\r");
    run.put("wire.jsonl", &raw);
    let db = run.ledger();
    let mut appended = false;
    let result = preview::scan(&db, run.kimi("wire.jsonl", "live"), |progress| {
        if !appended {
            OpenOptions::new()
                .append(true)
                .open(run.0.join("wire.jsonl"))
                .unwrap()
                .write_all(b"\n")
                .unwrap();
            appended = true;
        }
        assert_eq!(progress.horizon, raw.len() as u64);
        Continue(())
    })
    .unwrap();
    assert_eq!(result.outcome, Outcome::AwaitingLine);
    assert_eq!(result.progress.through, prefix.len() as u64);
    assert_eq!(result.progress.remaining_bytes(), ending.len() as u64 + 1);
    assert_eq!(result.added.known_tokens, None);
    assert!(result.needs_review());
    assert!(result.appended);
    drop(db);
    let next = preview::scan(&run.ledger(), run.kimi("wire.jsonl", "live"), |_| {
        Continue(())
    })
    .unwrap();
    assert_eq!(next.added.known_tokens, Some(120));
    assert_eq!(next.progress.complete_lines, 1051);
    assert_eq!(next.progress.remaining_bytes(), 0);
    assert!(!next.appended);
}

#[test]
fn codex_delta_requires_continuity_across_batches_and_is_not_a_total() {
    for (gap, end, expected, flagged) in [
        ("", 129, Some(9), 0),
        ("bad\n", 129, None, 1),
        ("", 20, None, 0),
    ] {
        let run = Run::new();
        let header = row(METERS, 1);
        let count = row(METERS, 2);
        let raw = format!(
            "{header}{count}{}{gap}{}{}",
            filler(600),
            filler(600),
            count.replace("120", &end.to_string())
        );
        run.put("rollout.jsonl", &raw);
        let db = run.ledger();
        let scan = preview::scan(&db, totals(&run), |_| Continue(())).unwrap();
        assert_eq!(scan.progress.remaining_bytes(), 0);
        assert_eq!(scan.progress.flagged_lines, flagged);
        assert_eq!(scan.added.known_tokens, expected);
        assert_eq!(scan.source_pending, u64::from(expected.is_none()));
        assert_eq!(scan.needs_review(), expected.is_none());
        assert_eq!(db.baseline("codex", "start").unwrap(), None);
        assert_eq!(db.pending("codex", "end").unwrap(), None);
        let committed = sync_once(&db, &mut [totals(&run)]);
        assert_eq!(scan.effects, committed.codex.effects());
        assert_eq!(db.baseline("codex", "end").unwrap(), Some(end));
        let actual = db
            .get("codex", "end")
            .unwrap()
            .and_then(|r| r.tokens.output);
        assert_eq!(actual.map(u128::from), expected);
        assert_eq!(
            db.pending("codex", "end").unwrap().is_some(),
            expected.is_none()
        );
    }
}

#[test]
fn kimi_late_model_and_repeated_terminal_across_segments_have_one_net_addition() {
    let run = Run::new();
    let first = row(NESTED, 2);
    let prefix = format!("{first}{}", filler(1050));
    let raw = format!("{prefix}{}{first}", row(NESTED, 1));
    run.put("wire.jsonl", &raw);
    let db = run.ledger();
    let response = preview::scan(&db, nested(&run, prefix.len() as u64), |_| Continue(())).unwrap();
    assert_eq!(response.effects.inserted, 1);
    assert_eq!(response.effects.corrected, 1);
    assert_eq!(response.added.records, 1);
    assert_eq!(response.added.known_tokens, Some(27));
    assert_eq!(response.added.incomplete, 1);
    assert_eq!(response.added.with_model, 1);
    assert_eq!(response.corrected.records, 0);
    assert_eq!(db.cursor("kimi", "loop").unwrap(), 0);
    let actual = sync_once(&db, &mut [nested(&run, prefix.len() as u64)]);
    assert_eq!(actual.kimi.effects(), response.effects);
    let stored = run
        .ledger()
        .get("kimi", &worker().key("demo"))
        .unwrap()
        .unwrap();
    assert_eq!(stored.raw_model.as_deref(), Some("synthetic-hint"));
    assert_eq!(stored.tokens.known_total().unwrap(), (27, false));
}

#[test]
fn cancel_and_reopen_start_at_the_durable_cursor_and_keep_the_last_success() {
    let run = Run::new();
    let prefix = row(WIRE, 2);
    run.put("wire.jsonl", prefix);
    let done = sync_once(&run.ledger(), &mut [run.kimi("wire.jsonl", "live")]);
    let before = done.kimi.last_success_ms.unwrap();
    let raw = format!("{prefix}{}{}", filler(1280), row(WIRE, 3));
    run.put("wire.jsonl", &raw);
    let selection = || {
        SelectedFile::kimi(
            kimi::WireInput {
                sessions_root: &run.0,
                relative_wire: Path::new("wire.jsonl"),
                stream: "live",
            },
            |offset, _| {
                assert!(offset >= prefix.len() as u64);
                Some(kimi::Binding::Independent(kimi::Identity {
                    key: "new".into(),
                    session: "synthetic".into(),
                    agent: None,
                    parent_agent: None,
                }))
            },
        )
    };
    let mut callbacks = 0;
    let first = preview::scan(&run.ledger(), selection(), |progress| {
        assert_eq!(progress.start, prefix.len() as u64);
        assert!(progress.remaining_bytes() > 0);
        callbacks += 1;
        Break(())
    });
    assert_eq!(first.unwrap_err(), Failure::Cancelled);
    assert_eq!(callbacks, 1);
    for _ in 0..2 {
        let db = Ledger::open_dashboard_readonly(&run.0.join("usage.sqlite3"))
            .unwrap()
            .unwrap();
        let result = preview::scan(&db, selection(), |_| Continue(())).unwrap();
        assert_eq!(result.progress.start, prefix.len() as u64);
        assert_eq!(result.progress.complete_lines, 1281);
        assert_eq!(result.added.known_tokens, Some(80));
        assert_eq!(db.cursor("kimi", "live").unwrap(), prefix.len() as u64);
        assert_eq!(db.last_sync_success_ms(Source::Kimi).unwrap(), Some(before));
        assert!(db.get("kimi", "new").unwrap().is_none());
    }
}

#[test]
fn scans_beyond_the_confirmable_limit_in_bounded_steps_without_acknowledging_input() {
    let run = Run::new();
    let prefix = filler(1280);
    let raw = format!("{prefix}{}", row(WIRE, 2));
    run.put("wire.jsonl", &raw);
    let db = run.ledger();
    let mut progress = Vec::new();
    let result = preview::scan(&db, run.kimi("wire.jsonl", "large"), |p| {
        progress.push(p);
        Continue(())
    })
    .unwrap();
    assert_eq!(progress.len(), 6);
    assert_eq!(progress[0].complete_lines, 256);
    assert_eq!(progress[0].through, filler(256).len() as u64);
    assert_eq!(
        progress[0].remaining_bytes(),
        (raw.len() - filler(256).len()) as u64
    );
    assert!(
        progress
            .iter()
            .all(|p| p.start == 0 && p.horizon == raw.len() as u64)
    );
    assert!(progress.windows(2).all(|p| p[0].through < p[1].through));
    assert_eq!(result.progress, *progress.last().unwrap());
    assert_eq!(result.progress.complete_lines, 1281);
    assert_eq!(result.progress.remaining_bytes(), 0);
    assert_eq!(result.outcome, Outcome::ReadThrough);
    assert_eq!(result.effects.inserted, 1);
    assert_eq!(result.added.known_tokens, Some(120));
    assert_eq!(db.cursor("kimi", "large").unwrap(), 0);
    assert!(db.get("kimi", "one-kimi").unwrap().is_none());
    assert_eq!(db.last_sync_success_ms(Source::Kimi).unwrap(), None);
    assert_eq!(
        preview::file(&db, run.kimi("wire.jsonl", "large")).err(),
        Some(Failure::PreviewLimit)
    );
}

#[test]
fn a_clean_read_of_a_gapped_file_keeps_the_review_warning_local_after_reopen() {
    let run = Run::new();
    run.put("gap.jsonl", &format!("{}bad\n", codex_pair()));
    run.put("clean.jsonl", &codex_pair());
    let mut selected = [
        run.codex("gap.jsonl", "with-gap"),
        run.codex("clean.jsonl", "clean"),
    ];
    let seed = sync_once(&run.ledger(), &mut selected);
    assert_eq!(seed.codex.effects().isolated_added, 1);
    let db = Ledger::open_dashboard_readonly(&run.0.join("usage.sqlite3"))
        .unwrap()
        .unwrap();
    for (file, expected) in selected.into_iter().zip([true, false]) {
        let result = preview::scan(&db, file, |_| Continue(())).unwrap();
        assert_eq!(result.outcome, Outcome::ReadThrough);
        assert_eq!(result.progress.complete_lines, 0);
        assert_eq!(result.progress.flagged_lines, 0);
        assert_eq!(result.effects, Default::default());
        assert_eq!(result.needs_review(), expected);
        assert_eq!(result.prior_isolated, u64::from(expected));
    }
}
