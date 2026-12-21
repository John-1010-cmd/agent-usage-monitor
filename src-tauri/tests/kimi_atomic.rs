use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    kimi::{Binding, Identity, Kind, WireInput, sync_file},
    ledger::Ledger,
};

const PARENT: &str = include_str!("fixtures/kimi/parent.wire.jsonl");
const TURN: &str = "turn:fixture-turn-a";
const ORIGIN: i64 = 1_735_689_600_000;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work/native");
        fs::create_dir_all(&root).unwrap();
        loop {
            let dir = root.join(format!(
                "kimi-atomic-{}-{}",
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

    fn append(&self, directory: &str, bytes: &str) {
        fs::create_dir_all(self.0.join(directory)).unwrap();
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join(directory).join("wire.jsonl"))
            .unwrap()
            .write_all(bytes.as_bytes())
            .unwrap();
    }

    fn input<'a>(&'a self, relative_wire: &'a str, stream: &'a str) -> WireInput<'a> {
        WireInput {
            sessions_root: &self.0,
            relative_wire: Path::new(relative_wire),
            stream,
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0)
            && !std::thread::panicking()
        {
            panic!("remove {:?}: {error}", self.0);
        }
    }
}

fn turn() -> Identity {
    Identity {
        key: TURN.into(),
        session: "fixture-session-a".into(),
        agent: Some("fixture-parent".into()),
        parent_agent: None,
    }
}

#[test]
fn a_completed_turn_and_its_byte_cursor_survive_reopening() {
    let files = Scratch::new();
    let (first, remainder) = PARENT.split_once('\n').unwrap();
    let (terminal, _) = remainder.split_once('\n').unwrap();
    files.append("parent", &format!("{first}\n{terminal}"));
    let input = || files.input("parent/wire.jsonl", "parent-opaque-stream");
    {
        let ledger = files.open();
        let progress = sync_file(&ledger, input(), |_, _| panic!("unread terminal bound")).unwrap();
        assert_eq!(
            (progress.from, progress.through),
            (0, first.len() as u64 + 1)
        );
        assert!(progress.partial_tail);
        assert!(ledger.get("kimi", TURN).unwrap().is_none());
    }
    files.append("parent", "\n");
    let through = (first.len() + terminal.len() + 2) as u64;
    {
        let ledger = files.open();
        let progress = sync_file(&ledger, input(), |_, kind| {
            assert_eq!(kind, Kind::Turn);
            Some(Binding::Fallback(turn()))
        })
        .unwrap();
        assert_eq!(
            (progress.from, progress.through),
            (first.len() as u64 + 1, through)
        );
    }
    let ledger = files.open();
    let booked = ledger.get("kimi", TURN).unwrap().unwrap();
    assert_eq!(booked.session.as_deref(), Some("fixture-session-a"));
    assert_eq!(booked.tokens.output, Some(30));
    assert_eq!(booked.tokens.new_input, None);
    assert_eq!(
        ledger.events_between(ORIGIN, ORIGIN + 4_000).unwrap(),
        vec![booked]
    );
    assert_eq!(
        ledger.cursor("kimi", "parent-opaque-stream").unwrap(),
        through
    );
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 0);
    assert_eq!(
        ledger.kimi_detail(TURN).unwrap().unwrap().agent,
        turn().agent
    );
}

#[test]
fn a_failed_replacement_rolls_back_both_events_and_the_unbound_checkpoint() {
    use agent_usage_monitor::{kimi::SyncError, ledger::Error};
    use rusqlite::{Connection, ErrorCode};

    let files = Scratch::new();
    let initial: String = PARENT.split_inclusive('\n').take(2).collect();
    files.append("parent", &initial);
    files.append("a", include_str!("fixtures/kimi/child-a.wire.jsonl"));
    files.append("b", include_str!("fixtures/kimi/child-b.wire.jsonl"));
    let bind_parent = |_, kind| match kind {
        Kind::Turn => Some(Binding::Fallback(turn())),
        Kind::TurnEnd => Some(close()),
        _ => None,
    };
    let sync = |ledger: &Ledger| {
        sync_file(
            ledger,
            files.input("parent/wire.jsonl", "atomic-stream"),
            bind_parent,
        )
    };
    let (fallback, source_revision, historical_revision) = {
        let ledger = files.open();
        sync(&ledger).unwrap();
        sync_file(&ledger, files.input("a/wire.jsonl", "a"), |_, _| {
            Some(member(step(STEP_A, "fixture-child-a")))
        })
        .unwrap();
        sync_file(&ledger, files.input("b/wire.jsonl", "b"), |_, _| {
            Some(member(step(STEP_B, "fixture-child-b")))
        })
        .unwrap();
        (
            ledger.get("kimi", TURN).unwrap().unwrap(),
            ledger.source_revision("kimi").unwrap(),
            ledger.historical_revision().unwrap(),
        )
    };
    let closure = PARENT.split_inclusive('\n').nth(2).unwrap();
    let unbound = include_str!("fixtures/kimi/unbound.wire.jsonl")
        .split_inclusive('\n')
        .next()
        .unwrap();
    files.append("parent", closure);
    files.append("parent", unbound);
    let through = (initial.len() + closure.len() + unbound.len()) as u64;
    {
        let ledger = files.open();
        let reader = Connection::open(files.0.join("usage.sqlite3")).unwrap();
        reader
            .pragma_update(None, "journal_mode", "DELETE")
            .unwrap();
        // A real SQLite shared lock permits a writer to stage the transaction but bars COMMIT.
        reader.execute_batch("BEGIN").unwrap();
        let _: i64 = reader
            .query_row("SELECT COUNT(*) FROM usage_events", [], |row| row.get(0))
            .unwrap();
        let blocked = sync(&ledger);
        assert!(
            matches!(
                &blocked,
                Err(SyncError::Ledger(Error::Sqlite(rusqlite::Error::SqliteFailure(err, _))))
                    if err.code == ErrorCode::DatabaseBusy
            ),
            "unexpected commit result: {blocked:?}"
        );
    }
    {
        let ledger = files.open();
        assert_eq!(
            ledger.events_between(ORIGIN, ORIGIN + 4_000).unwrap(),
            [fallback]
        );
        assert_eq!(ledger.kimi_deferred_count().unwrap(), 0);
        assert_eq!(
            ledger.cursor("kimi", "atomic-stream").unwrap(),
            initial.len() as u64
        );
        assert_eq!(ledger.source_revision("kimi").unwrap(), source_revision);
        assert_eq!(ledger.historical_revision().unwrap(), historical_revision);
        // Discard progress and reopen as if the caller never published notification.
        let _ = sync(&ledger).unwrap();
    }
    let ledger = files.open();
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 1);
    assert_eq!(ledger.cursor("kimi", "atomic-stream").unwrap(), through);
    assert!(ledger.get("kimi", TURN).unwrap().is_none());
    let committed = ledger.events_between(ORIGIN, ORIGIN + 4_000).unwrap();
    assert_eq!(
        committed
            .iter()
            .map(|r| (r.key.as_str(), r.tokens.output))
            .collect::<Vec<_>>(),
        [(STEP_B, Some(20)), (STEP_A, Some(10))]
    );
    assert_eq!(sync(&ledger).unwrap().complete_lines, 0);
    let rescanned = sync_file(
        &ledger,
        files.input("parent/wire.jsonl", "same-file-other-stream"),
        bind_parent,
    )
    .unwrap();
    assert_eq!(rescanned.complete_lines, 4);
    assert_eq!(
        ledger.events_between(ORIGIN, ORIGIN + 4_000).unwrap(),
        committed
    );
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 1);
    assert_eq!(
        ledger.historical_revision().unwrap(),
        historical_revision + 1
    );
}

const STEP_A: &str = "step:fixture-a";
const STEP_B: &str = "step:fixture-b";

fn step(key: &str, agent: &str) -> Identity {
    Identity {
        key: key.into(),
        session: turn().session,
        agent: Some(agent.into()),
        parent_agent: turn().agent,
    }
}

fn member(step: Identity) -> Binding {
    Binding::Member { turn: turn(), step }
}

fn close() -> Binding {
    Binding::Complete {
        turn: turn(),
        steps: vec![STEP_A.into(), STEP_B.into()],
    }
}

#[test]
fn same_turn_members_wait_for_the_exact_closure_and_known_bucket_agreement() {
    let files = Scratch::new();
    files.append("parent", PARENT);
    let child_a = include_str!("fixtures/kimi/child-a.wire.jsonl")
        .lines()
        .nth(1)
        .unwrap();
    let child_b = include_str!("fixtures/kimi/child-b.wire.jsonl")
        .lines()
        .nth(1)
        .unwrap();
    // Even one known contradictory bucket disqualifies the formally closed group.
    files.append("a", &format!("{child_a}\n"));
    files.append(
        "b",
        &format!(
            "{}\n",
            child_b.replace("\"output_tokens\":20", "\"output_tokens\":21")
        ),
    );
    {
        let ledger = files.open();
        sync_file(
            &ledger,
            files.input("parent/wire.jsonl", "parent"),
            |_, kind| match kind {
                Kind::Turn => Some(Binding::Fallback(turn())),
                Kind::TurnEnd => Some(close()),
                _ => None,
            },
        )
        .unwrap();
        sync_file(&ledger, files.input("a/wire.jsonl", "a"), |_, _| {
            Some(member(step(STEP_A, "fixture-child-a")))
        })
        .unwrap();
        assert_eq!(
            ledger.kimi_deferred_count().unwrap(),
            0,
            "a known member is not unbound"
        );
    }
    {
        let ledger = files.open();
        sync_file(&ledger, files.input("b/wire.jsonl", "b"), |_, _| {
            Some(member(step(STEP_B, "fixture-child-b")))
        })
        .unwrap();
    }
    let ledger = files.open();
    let rows = ledger.events_between(ORIGIN, ORIGIN + 4_000).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, TURN);
    assert_eq!(rows[0].tokens.output, Some(30));
    assert!(ledger.kimi_detail(STEP_A).unwrap().is_none());
    assert!(ledger.kimi_detail(STEP_B).unwrap().is_none());
    assert_eq!(ledger.historical_revision().unwrap(), 0);
}

#[test]
fn late_legacy_usage_never_rebooks_finalized_steps_and_disagreement_is_visible() {
    for (reported, expected_deferred) in [(30, 0), (31, 1)] {
        let files = Scratch::new();
        let end_turn = PARENT.lines().nth(2).unwrap();
        files.append("scope", &format!("{end_turn}\n"));
        sync_file(
            &files.open(),
            files.input("scope/wire.jsonl", "scope"),
            |_, _| Some(close()),
        )
        .unwrap();
        for (file, key, output) in [("a", STEP_A, 10), ("b", STEP_B, 20)] {
            files.append(file, &priced_wire("step.end", output));
            let relative = format!("{file}/wire.jsonl");
            sync_file(&files.open(), files.input(&relative, file), |_, _| {
                Some(member(step(key, file)))
            })
            .unwrap();
        }
        let ledger = files.open();
        let committed = ledger.events_between(ORIGIN, ORIGIN + 4_000).unwrap();
        assert_eq!(committed.len(), 2);
        assert_eq!(
            committed
                .iter()
                .map(|row| row.tokens.output.unwrap())
                .sum::<u64>(),
            30
        );
        let revision = ledger.historical_revision().unwrap();
        drop(ledger);
        files.append("legacy", &priced_wire("turn", reported));
        for stream in ["legacy", "legacy-replay"] {
            sync_file(
                &files.open(),
                files.input("legacy/wire.jsonl", stream),
                |_, _| Some(Binding::Fallback(turn())),
            )
            .unwrap();
            let ledger = files.open();
            assert_eq!(
                ledger.events_between(ORIGIN, ORIGIN + 4_000).unwrap(),
                committed
            );
            assert!(ledger.get("kimi", TURN).unwrap().is_none());
            assert_eq!(ledger.historical_revision().unwrap(), revision);
            assert_eq!(
                ledger.kimi_deferred_count().unwrap(),
                expected_deferred,
                "late aggregate {reported}"
            );
        }
    }
}

fn priced_wire(kind: &str, output: u64) -> String {
    format!(
        "{{\"type\":\"{kind}\",\"timestamp\":\"2025-01-01T00:00:03.100Z\",\"payload\":{{\"usage\":{{\"new_input_tokens\":0,\"cache_read_tokens\":0,\"cache_write_tokens\":0,\"output_tokens\":{output}}}}}}}\n"
    )
}

#[test]
fn priced_fallback_waits_for_every_original_quote_and_split_rows_stay_frozen() {
    use agent_usage_monitor::{
        catalog::{Catalog, CatalogEntry, Layer, Rule},
        ledger::{Batch, Candidate},
    };

    let files = Scratch::new();
    let ledger = files.open();
    let catalog = |version: &str, multiplier: &str, rules: &[(&str, &str)]| Catalog {
        version: version.into(),
        multipliers: [("kimi".into(), multiplier.into())].into(),
        entries: rules
            .iter()
            .map(|(model, rate)| CatalogEntry {
                layer: Layer::Builtin,
                source: "kimi".into(),
                model: (*model).into(),
                rule: Rule::Rates(["0", "0", "0", rate].map(str::to_owned)),
            })
            .collect(),
        ..Catalog::default()
    };
    ledger
        .activate_catalog(&catalog(
            "kimi-P1",
            "1.5",
            &[
                ("old-aggregate", "10"),
                ("fixture-kimi-alpha", "14"),
                ("fixture-kimi-beta", "20"),
            ],
        ))
        .unwrap();
    files.append("priced-parent", &priced_wire("turn", 30));
    let parent = || files.input("priced-parent/wire.jsonl", "priced-parent");
    sync_file(&ledger, parent(), |_, _| Some(Binding::Fallback(turn()))).unwrap();
    let wire_turn = ledger.get("kimi", TURN).unwrap().unwrap();
    // The synthetic legacy wire has no model. Supply a trusted pricing correction via
    // the existing Ledger seam, retaining the same wire-owned row and measurement.
    ledger
        .commit(Batch {
            source: "kimi",
            stream: "trusted-model-correction",
            from: 0,
            through: 0,
            states: &[],
            events: &[Candidate {
                key: TURN.into(),
                revision: wire_turn.revision + 1,
                occurred_at_ms: wire_turn.occurred_at_ms,
                session: wire_turn.session,
                raw_model: Some("old-aggregate".into()),
                tokens: wire_turn.tokens,
                ..Candidate::default()
            }],
        })
        .unwrap();
    let fallback = ledger.get("kimi", TURN).unwrap().unwrap();
    assert_eq!(fallback.first_ingest_seq, wire_turn.first_ingest_seq);
    assert_eq!(
        fallback.charge.as_ref().expect("old parent estimate").total,
        "0.00045"
    );
    let history = ledger.historical_revision().unwrap();
    ledger
        .activate_catalog(&catalog(
            "kimi-P2",
            "3",
            &[
                ("old-aggregate", "100"),
                ("fixture-kimi-alpha", "100"),
                ("fixture-kimi-beta", "100"),
            ],
        ))
        .unwrap();
    files.append("a", &priced_wire("step.end", 10));
    files.append("b", &priced_wire("step.end", 20));
    let a = || step(STEP_A, "fixture-child-a");
    let b = || step(STEP_B, "fixture-child-b");
    sync_file(&ledger, files.input("a/wire.jsonl", "a"), |_, _| {
        Some(member(a()))
    })
    .unwrap();
    sync_file(&ledger, files.input("b/wire.jsonl", "b"), |_, _| {
        Some(member(b()))
    })
    .unwrap();
    let aliases = include_str!("fixtures/kimi/pairs.wire.jsonl");
    files.append("alias-a", &format!("{}\n", aliases.lines().next().unwrap()));
    sync_file(
        &ledger,
        files.input("alias-a/wire.jsonl", "alias-a"),
        |_, _| Some(member(a())),
    )
    .unwrap();
    files.append("priced-parent", PARENT.lines().nth(2).unwrap());
    files.append("priced-parent", "\n");
    sync_file(&ledger, parent(), |_, _| Some(close())).unwrap();
    assert_eq!(ledger.get("kimi", TURN).unwrap(), Some(fallback));
    assert!(ledger.get("kimi", STEP_A).unwrap().is_none());
    assert!(ledger.get("kimi", STEP_B).unwrap().is_none());
    assert_eq!(ledger.historical_revision().unwrap(), history);
    drop(ledger);

    files.append("alias-b", &format!("{}\n", aliases.lines().nth(1).unwrap()));
    {
        let ledger = files.open();
        sync_file(
            &ledger,
            files.input("alias-b/wire.jsonl", "alias-b"),
            |_, _| Some(member(b())),
        )
        .unwrap();
    }
    let ledger = files.open();
    assert!(ledger.get("kimi", TURN).unwrap().is_none());
    let row_a = ledger.get("kimi", STEP_A).unwrap().unwrap();
    let row_b = ledger.get("kimi", STEP_B).unwrap().unwrap();
    for (row, expected) in [(&row_a, "0.00021"), (&row_b, "0.0006")] {
        assert_eq!(row.charge.as_ref().unwrap().total, expected);
        assert_eq!(row.price.as_ref().unwrap().multiplier, "1.5");
        let audit = row.pricing_audit.as_ref().unwrap();
        assert_eq!(audit.catalog_version, "kimi-P1");
        assert!(audit.frozen);
    }
    assert_eq!(ledger.historical_revision().unwrap(), history + 1);
    sync_file(&ledger, parent(), |_, _| {
        panic!("committed wire record repeated")
    })
    .unwrap();
    sync_file(
        &ledger,
        files.input("alias-a/wire.jsonl", "replay-a"),
        |_, _| Some(member(a())),
    )
    .unwrap();
    assert_eq!(ledger.get("kimi", STEP_A).unwrap(), Some(row_a));
    assert_eq!(ledger.get("kimi", STEP_B).unwrap(), Some(row_b));
    assert_eq!(ledger.historical_revision().unwrap(), history + 1);
}

#[test]
fn a_model_only_record_cannot_expand_or_block_the_attested_terminal_scope() {
    let files = Scratch::new();
    let preclose: String = PARENT.split_inclusive('\n').take(2).collect();
    files.append("parent", &preclose);
    let parent = || files.input("parent/wire.jsonl", "parent");
    let a = || step(STEP_A, "fixture-child-a");
    let b = || step(STEP_B, "fixture-child-b");
    files.append("a", include_str!("fixtures/kimi/child-a.wire.jsonl"));
    files.append("b", include_str!("fixtures/kimi/child-b.wire.jsonl"));
    files.append(
        "unmeasured-model",
        "{\"type\":\"usage.record\",\"payload\":{\"model\":\"isolated-alias\"}}\n",
    );
    {
        let ledger = files.open();
        sync_file(&ledger, parent(), |_, _| Some(Binding::Fallback(turn()))).unwrap();
        sync_file(
            &ledger,
            files.input("unmeasured-model/wire.jsonl", "unmeasured-model"),
            |_, _| Some(member(step("step:unmeasured", "fixture-child-c"))),
        )
        .unwrap();
        sync_file(&ledger, files.input("a/wire.jsonl", "a"), |_, _| {
            Some(member(a()))
        })
        .unwrap();
        sync_file(&ledger, files.input("b/wire.jsonl", "b"), |_, _| {
            Some(member(b()))
        })
        .unwrap();
        assert_eq!(
            ledger.get("kimi", TURN).unwrap().unwrap().tokens.output,
            Some(30)
        );
    }
    files.append("parent", PARENT.split_inclusive('\n').nth(2).unwrap());
    sync_file(&files.open(), parent(), |_, _| Some(close())).unwrap();

    let ledger = files.open();
    assert!(ledger.get("kimi", TURN).unwrap().is_none());
    assert!(ledger.get("kimi", "step:unmeasured").unwrap().is_none());
    assert!(ledger.kimi_detail("step:unmeasured").unwrap().is_none());
    assert_eq!(
        ledger.get("kimi", STEP_A).unwrap().unwrap().tokens.output,
        Some(10)
    );
    assert_eq!(
        ledger.get("kimi", STEP_B).unwrap().unwrap().tokens.output,
        Some(20)
    );
}

#[test]
fn a_late_bound_alias_on_an_already_priced_step_replays_the_frozen_catalog() {
    use agent_usage_monitor::{
        catalog::{Catalog, CatalogEntry, Layer, Rule},
        ledger::{Batch, Candidate},
    };

    let files = Scratch::new();
    let a = || step(STEP_A, "fixture-child-a");
    files.append("step", &priced_wire("step.end", 10));
    files.append(
        "alias",
        include_str!("fixtures/kimi/pairs.wire.jsonl")
            .split_inclusive('\n')
            .next()
            .unwrap(),
    );
    {
        let ledger = files.open();
        let catalog =
            |version: &str, multiplier: &str, original_rate: &str, alias_rate: &str| Catalog {
                version: version.into(),
                entries: [
                    ("old-model", original_rate),
                    ("fixture-kimi-alpha", alias_rate),
                ]
                .into_iter()
                .map(|(model, rate)| CatalogEntry {
                    layer: Layer::Builtin,
                    source: "kimi".into(),
                    model: model.into(),
                    rule: Rule::Rates(["0", "0", "0", rate].map(str::to_owned)),
                })
                .collect(),
                multipliers: [("kimi".into(), multiplier.into())].into(),
                ..Catalog::default()
            };
        ledger
            .activate_catalog(&catalog("old", "1.5", "10", "14"))
            .unwrap();
        sync_file(&ledger, files.input("step/wire.jsonl", "step"), |_, _| {
            Some(Binding::Independent(a()))
        })
        .unwrap();
        let row = ledger.get("kimi", STEP_A).unwrap().unwrap();
        ledger
            .commit(Batch {
                source: "kimi",
                stream: "trusted-model-correction",
                from: 0,
                through: 0,
                states: &[],
                events: &[Candidate {
                    key: STEP_A.into(),
                    revision: row.revision + 1,
                    occurred_at_ms: row.occurred_at_ms,
                    session: row.session,
                    response: row.response,
                    tokens: row.tokens,
                    raw_model: Some("old-model".into()),
                    ..Candidate::default()
                }],
            })
            .unwrap();
        ledger
            .activate_catalog(&catalog("new", "3", "200", "200"))
            .unwrap();
    }
    let ledger = files.open();
    let before = ledger.get("kimi", STEP_A).unwrap().unwrap();
    assert_eq!(before.charge.as_ref().unwrap().total, "0.00015");
    let history = ledger.historical_revision().unwrap();
    sync_file(&ledger, files.input("alias/wire.jsonl", "alias"), |_, _| {
        Some(Binding::Independent(a()))
    })
    .unwrap();
    drop(ledger);

    let ledger = files.open();
    let corrected = ledger.get("kimi", STEP_A).unwrap().unwrap();
    assert_eq!(corrected.raw_model.as_deref(), Some("fixture-kimi-alpha"));
    assert_eq!(corrected.charge.as_ref().unwrap().total, "0.00021");
    assert_eq!(
        corrected.pricing_audit.as_ref().unwrap().catalog_version,
        "old"
    );
    assert_eq!(corrected.first_ingest_seq, before.first_ingest_seq);
    assert_eq!(corrected.tokens, before.tokens);
    assert!(ledger.kimi_detail(STEP_A).unwrap().is_some());
    assert_eq!(ledger.historical_revision().unwrap(), history + 1);
    sync_file(
        &ledger,
        files.input("alias/wire.jsonl", "alias-replay"),
        |_, _| Some(Binding::Independent(a())),
    )
    .unwrap();
    assert_eq!(ledger.get("kimi", STEP_A).unwrap(), Some(corrected));
    assert_eq!(ledger.historical_revision().unwrap(), history + 1);
}

#[test]
fn a_competing_kimi_commit_cannot_be_overwritten_by_an_old_read() {
    use agent_usage_monitor::{kimi::SyncError, ledger::Error};

    let files = Scratch::new();
    let terminal = PARENT.split_inclusive('\n').nth(1).unwrap();
    files.append("older-read", terminal);
    files.append("newer-commit", terminal);
    {
        let older = files.open();
        let newer = files.open();
        let error = sync_file(
            &older,
            files.input("older-read/wire.jsonl", "older-read"),
            |_, _| {
                sync_file(
                    &newer,
                    files.input("newer-commit/wire.jsonl", "newer-commit"),
                    |_, _| Some(Binding::Fallback(turn())),
                )
                .unwrap();
                let mut old = turn();
                old.key = "turn:blocked-by-newer-commit".into();
                Some(Binding::Fallback(old))
            },
        )
        .unwrap_err();
        assert!(matches!(
            error,
            SyncError::Ledger(Error::SourceRevisionConflict { .. })
        ));
    }
    let ledger = files.open();
    assert_eq!(ledger.cursor("kimi", "older-read").unwrap(), 0);
    assert_eq!(
        ledger.cursor("kimi", "newer-commit").unwrap(),
        terminal.len() as u64
    );
    assert!(
        ledger
            .get("kimi", "turn:blocked-by-newer-commit")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        ledger.get("kimi", TURN).unwrap().unwrap().tokens.output,
        Some(30)
    );
}

#[test]
fn historical_import_separates_removed_turn_from_both_new_steps() {
    use agent_usage_monitor::{
        preview,
        sync::{SelectedFile, Source},
    };
    let files = Scratch::new();
    let db = files.open();
    files.append(
        "parent",
        &PARENT.split_inclusive('\n').take(2).collect::<String>(),
    );
    let parent = || files.input("parent/wire.jsonl", "parent");
    sync_file(&db, parent(), |_, _| Some(Binding::Fallback(turn()))).unwrap();
    files.append("parent", PARENT.split_inclusive('\n').nth(2).unwrap());
    files.append("a", include_str!("fixtures/kimi/child-a.wire.jsonl"));
    files.append("b", include_str!("fixtures/kimi/child-b.wire.jsonl"));
    let plan = preview::files(
        &db,
        vec![
            SelectedFile::kimi(parent(), |_, _| Some(close())),
            SelectedFile::kimi(files.input("a/wire.jsonl", "a"), |_, _| {
                Some(member(step(STEP_A, "fixture-child-a")))
            }),
            SelectedFile::kimi(files.input("b/wire.jsonl", "b"), |_, _| {
                Some(member(step(STEP_B, "fixture-child-b")))
            }),
        ],
    )
    .unwrap();
    let diff = plan.totals(Source::Kimi).unwrap();
    assert_eq!(
        (
            diff.added.records,
            diff.removed.records,
            diff.corrected_after.records
        ),
        (2, 1, 0)
    );
    assert_eq!(
        db.get("kimi", TURN).unwrap().unwrap().tokens.output,
        Some(30)
    );
    plan.confirm().unwrap();
    assert!(db.get("kimi", TURN).unwrap().is_none());
    assert_eq!(db.events_between(ORIGIN, ORIGIN + 4000).unwrap().len(), 2);
}
