#![cfg(unix)]

use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    kimi::{Binding, Identity, Kind, WireInput},
    ledger::{Effects, Ledger},
    sync::{SelectedFile, SourceReport, sync_once},
};

struct Run(PathBuf);

impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "kimi-sync-effects-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create Kimi sync fixture: {error}"),
            }
        }
    }

    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }

    fn append(&self, text: &str) -> u64 {
        self.append_to("wire.jsonl", text)
    }

    fn append_to(&self, relative: &str, text: &str) -> u64 {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut wire = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        wire.write_all(text.as_bytes()).unwrap();
        wire.metadata().unwrap().len()
    }

    fn select<'a>(
        &'a self,
        relative: &'a str,
        stream: &'a str,
        binding: impl FnMut(u64, Kind) -> Option<Binding> + 'a,
    ) -> SelectedFile<'a> {
        SelectedFile::kimi(
            WireInput {
                sessions_root: &self.0,
                relative_wire: Path::new(relative),
                stream,
            },
            binding,
        )
    }

    fn sync(
        &self,
        stream: &str,
        binding: impl FnMut(u64, Kind) -> Option<Binding>,
    ) -> SourceReport {
        sync_once(
            &self.open(),
            &mut [self.select("wire.jsonl", stream, binding)],
        )
        .kimi
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn identity(key: &str) -> Identity {
    Identity {
        key: key.into(),
        session: "synthetic".into(),
        agent: None,
        parent_agent: None,
    }
}

fn assert_effects(report: &SourceReport, lines: u64, expected: Effects) {
    assert_eq!(report.files.len(), 1);
    assert_eq!(report.files[0].confirmed_lines, lines);
    assert_eq!(report.files[0].effects, expected, "file effects");
    assert_eq!(report.effects(), expected, "source effects");
}

const STEP: &str = concat!(
    r#"{"type":"step.end","payload":{"usage":{"output_tokens":7}}}"#,
    "\n"
);
const IGNORE: &str = "{\"type\":\"step.start\"}\n";

#[test]
fn only_the_first_independent_booking_has_an_effect() {
    let run = Run::new();
    let through = run.append(&format!("{STEP}{IGNORE}"));
    let bind = |at, kind| {
        assert_eq!((at, kind), (0, Kind::StepEnd));
        Some(Binding::Independent(identity("independent")))
    };
    let first = run.sync("original", bind);
    let booked = run.open().get("kimi", "independent").unwrap().unwrap();
    assert_eq!(booked.tokens.output, Some(7));
    assert_effects(
        &first,
        2,
        Effects {
            inserted: 1,
            ..Effects::default()
        },
    );

    assert_effects(
        &run.sync("original", |_, _| panic!("the cursor was not retained")),
        0,
        Effects::default(),
    );
    assert_effects(&run.sync("rescan", bind), 2, Effects::default());
    let reopened = run.open();
    assert_eq!(reopened.get("kimi", "independent").unwrap(), Some(booked));
    assert_eq!(reopened.cursor("kimi", "rescan").unwrap(), through);
}

const ALIAS: &str = concat!(
    r#"{"type":"usage.record","payload":{"model":"trusted-model"}}"#,
    "\n"
);
const MODELED_STEP: &str = concat!(
    r#"{"type":"step.end","payload":{"model":"trusted-model","usage":{"output_tokens":7}}}"#,
    "\n"
);

#[test]
fn a_late_alias_counts_only_when_it_changes_the_booked_model() {
    let run = Run::new();
    let terminal_end = run.append(&format!("{STEP}{MODELED_STEP}"));
    let bind = |at, kind| {
        let key = match kind {
            Kind::StepEnd if at == 0 => "initially-unknown",
            Kind::StepEnd => "already-known",
            Kind::UsageRecord if at == terminal_end => "initially-unknown",
            Kind::UsageRecord => "already-known",
            _ => panic!("unexpected record: {kind:?}"),
        };
        Some(Binding::Independent(identity(key)))
    };
    assert_effects(
        &run.sync("model", bind),
        2,
        Effects {
            inserted: 2,
            ..Effects::default()
        },
    );
    let before = run
        .open()
        .get("kimi", "initially-unknown")
        .unwrap()
        .unwrap();
    let unchanged = run.open().get("kimi", "already-known").unwrap().unwrap();
    assert_eq!(before.raw_model, None);

    run.append(&format!("{ALIAS}{ALIAS}"));
    let report = run.sync("model", bind);
    let db = run.open();
    let after = db.get("kimi", "initially-unknown").unwrap().unwrap();
    assert_eq!(after.raw_model.as_deref(), Some("trusted-model"));
    assert_eq!(after.first_ingest_seq, before.first_ingest_seq);
    assert_eq!(after.tokens, before.tokens);
    assert_eq!(db.get("kimi", "already-known").unwrap(), Some(unchanged));
    drop(db);
    assert_effects(
        &report,
        2,
        Effects {
            corrected: 1,
            ..Effects::default()
        },
    );
    assert_effects(&run.sync("model-replay", bind), 4, Effects::default());
    assert_eq!(
        run.open().get("kimi", "initially-unknown").unwrap(),
        Some(after)
    );
}

const FALLBACK: &str = concat!(
    r#"{"type":"turn","payload":{"usage":{"output_tokens":30}}}"#,
    "\n"
);
const CLOSE: &str = "{\"type\":\"turn.end\",\"payload\":{}}\n";
const TURN: &str = "turn";
const A: &str = "step-a";
const B: &str = "step-b";

fn terminal(output: u64) -> String {
    format!("{{\"type\":\"step.end\",\"payload\":{{\"usage\":{{\"output_tokens\":{output}}}}}}}\n")
}

fn member(key: &str) -> Binding {
    Binding::Member {
        turn: identity(TURN),
        step: identity(key),
    }
}

fn closed(keys: &[&str]) -> Binding {
    Binding::Complete {
        turn: identity(TURN),
        steps: keys.iter().map(|key| (*key).into()).collect(),
    }
}

#[test]
fn preview_exposes_a_replaced_fallback_even_when_the_output_total_is_unchanged() {
    let run = Run::new();
    run.append(FALLBACK);
    let first = run.sync("preview", |_, _| Some(Binding::Fallback(identity(TURN))));
    assert_eq!(first.effects().inserted, 1);
    let db = run.open();
    let old = db.get("kimi", TURN).unwrap().unwrap();
    let split = run.append(&terminal(10));
    run.append(&format!("{}{CLOSE}", terminal(20)));
    let file = run.select("wire.jsonl", "preview", |at, kind| {
        Some(match kind {
            Kind::StepEnd => member(if at < split { A } else { B }),
            Kind::TurnEnd => closed(&[A, B]),
            _ => panic!("the old fallback is already acknowledged"),
        })
    });
    let plan = agent_usage_monitor::preview::file(&db, file).unwrap();
    assert_eq!(plan.changes().len(), 3);
    let mut outputs = Vec::new();
    for change in plan.changes() {
        match (&change.before, &change.after) {
            (Some(before), None) => assert_eq!(before, &old),
            (None, Some(after)) => outputs.push((after.key.as_str(), after.tokens.output)),
            _ => panic!("unexpected correction"),
        }
    }
    outputs.sort_unstable();
    assert_eq!(outputs, [(A, Some(10)), (B, Some(20))]);
    assert_eq!(db.get("kimi", TURN).unwrap().as_ref(), Some(&old));
    assert_effects(
        &plan.confirm().unwrap(),
        3,
        Effects {
            inserted: 2,
            removed: 1,
            ..Effects::default()
        },
    );
    drop(db);
    let reopened = run.open();
    assert!(reopened.get("kimi", TURN).unwrap().is_none());
    assert_eq!(
        reopened.get("kimi", A).unwrap().unwrap().tokens.output,
        Some(10)
    );
    assert_eq!(
        reopened.get("kimi", B).unwrap().unwrap().tokens.output,
        Some(20)
    );
}

#[test]
fn multi_preview_keeps_the_old_total_until_both_files_prove_the_replacement() {
    use agent_usage_monitor::preview::scan_files;
    use std::ops::ControlFlow::Continue;
    let run = Run::new();
    run.append(FALLBACK);
    let first = run.sync("original", |_, _| Some(Binding::Fallback(identity(TURN))));
    run.append_to("a/wire.jsonl", &terminal(10));
    run.append_to("b/wire.jsonl", &format!("{}{CLOSE}", terminal(20)));
    let step = || run.select("a/wire.jsonl", "a", |_, _| Some(member(A)));
    let rest = || {
        run.select("b/wire.jsonl", "b", |_, kind| {
            Some(match kind {
                Kind::StepEnd => member(B),
                Kind::TurnEnd => closed(&[A, B]),
                _ => panic!("unexpected kind"),
            })
        })
    };
    let missing = scan_files(&run.open(), vec![rest()], |_, _| Continue(()))
        .unwrap()
        .kimi;
    assert_eq!(missing.pending, Some(1));
    assert_eq!(missing.added.records, 0);
    assert_eq!(missing.removed.records, 0);
    let result = scan_files(&run.open(), vec![rest(), step()], |_, _| Continue(()))
        .unwrap()
        .kimi;
    assert_eq!(result.pending, Some(0));
    assert_eq!(result.removed.records, 1);
    assert_eq!(result.removed.known_tokens, Some(30));
    assert_eq!(result.added.records, 2);
    assert_eq!(result.added.known_tokens, Some(30));
    assert_eq!(result.corrected.records, 0);
    let db = run.open();
    assert_eq!(
        db.get("kimi", TURN).unwrap().unwrap().tokens.output,
        Some(30)
    );
    assert!(db.get("kimi", A).unwrap().is_none());
    assert_eq!(
        db.last_sync_success_ms(agent_usage_monitor::sync::Source::Kimi)
            .unwrap(),
        first.last_success_ms
    );
    assert_eq!(
        sync_once(&db, &mut [rest(), step()]).kimi.effects(),
        result.effects()
    );
    let reopened = run.open();
    assert!(reopened.get("kimi", TURN).unwrap().is_none());
    assert_eq!(
        reopened.get("kimi", A).unwrap().unwrap().tokens.output,
        Some(10)
    );
    assert_eq!(
        reopened.get("kimi", B).unwrap().unwrap().tokens.output,
        Some(20)
    );
}

#[test]
fn replacing_a_fallback_reports_each_write_without_transient_pending() {
    let run = Run::new();
    run.append(FALLBACK);
    let first = run.sync("split", |_, kind| {
        assert_eq!(kind, Kind::Turn);
        Some(Binding::Fallback(identity(TURN)))
    });
    assert_eq!(
        run.open().get("kimi", TURN).unwrap().unwrap().tokens.output,
        Some(30)
    );

    let a = terminal(10);
    let a_at = (FALLBACK.len() + CLOSE.len()) as u64;
    run.append(&format!("{CLOSE}{a}{}{ALIAS}", terminal(20)));
    let bind = |at, kind| {
        Some(match kind {
            Kind::Turn => Binding::Fallback(identity(TURN)),
            Kind::TurnEnd => closed(&[A, B]),
            Kind::StepEnd if at == a_at => member(A),
            Kind::StepEnd | Kind::UsageRecord => member(B),
        })
    };
    let report = run.sync("split", bind);
    let db = run.open();
    assert!(db.get("kimi", TURN).unwrap().is_none());
    let a = db.get("kimi", A).unwrap().unwrap();
    let b = db.get("kimi", B).unwrap().unwrap();
    assert_eq!(a.tokens.output, Some(10));
    assert_eq!(b.tokens.output, Some(20));
    assert_eq!(b.raw_model.as_deref(), Some("trusted-model"));
    drop(db);
    assert_effects(
        &report,
        4,
        Effects {
            inserted: 2,
            removed: 1,
            ..Effects::default()
        },
    );
    assert_effects(
        &first,
        1,
        Effects {
            inserted: 1,
            ..Effects::default()
        },
    );
    assert_effects(&run.sync("split-replay", bind), 5, Effects::default());
    let db = run.open();
    assert!(db.get("kimi", TURN).unwrap().is_none());
    assert_eq!(db.get("kimi", A).unwrap(), Some(a));
    assert_eq!(db.get("kimi", B).unwrap(), Some(b));
}

#[test]
fn only_a_measured_unbooked_step_enters_pending_even_if_seen_twice() {
    let run = Run::new();
    let through = run.append(&format!("{CLOSE}{ALIAS}{STEP}{STEP}"));
    let bind = |_, kind| {
        Some(match kind {
            Kind::TurnEnd => closed(&[A, B]),
            Kind::StepEnd => member(A),
            Kind::UsageRecord => Binding::Independent(identity("alias-only")),
            _ => panic!("unexpected record: {kind:?}"),
        })
    };
    let staged = run.sync("staged", bind);
    let db = run.open();
    for key in [A, B, "alias-only"] {
        assert!(db.get("kimi", key).unwrap().is_none());
    }
    assert_eq!(db.kimi_deferred_count().unwrap(), 0);
    assert_eq!(db.cursor("kimi", "staged").unwrap(), through);
    drop(db);
    assert_effects(
        &staged,
        4,
        Effects {
            pending_added: 1,
            ..Effects::default()
        },
    );
    assert_effects(&run.sync("staged-replay", bind), 4, Effects::default());
    assert_eq!(run.open().cursor("kimi", "staged-replay").unwrap(), through);
}

#[test]
fn a_later_file_resolves_all_earlier_members_in_the_same_sync() {
    let run = Run::new();
    let early_through = run.append_to(
        "early/wire.jsonl",
        &format!("{CLOSE}{}{}", terminal(10), terminal(20)),
    );
    let late_through = run.append(&terminal(8));
    let c = "step-c";
    let mut files = [
        run.select("early/wire.jsonl", "early", |at, kind| {
            Some(match kind {
                Kind::TurnEnd => closed(&[A, B, c]),
                Kind::StepEnd if at == CLOSE.len() as u64 => member(A),
                Kind::StepEnd => member(B),
                _ => panic!("unexpected record: {kind:?}"),
            })
        }),
        run.select("wire.jsonl", "late", |_, kind| {
            assert_eq!(kind, Kind::StepEnd);
            Some(member(c))
        }),
    ];
    let report = sync_once(&run.open(), &mut files).kimi;
    let db = run.open();
    assert_eq!(db.cursor("kimi", "early").unwrap(), early_through);
    assert_eq!(db.cursor("kimi", "late").unwrap(), late_through);
    for (key, output) in [(A, 10), (B, 20), (c, 8)] {
        assert_eq!(
            db.get("kimi", key).unwrap().unwrap().tokens.output,
            Some(output)
        );
    }
    assert_eq!(report.files.len(), 2);
    assert_eq!(report.files[0].confirmed_lines, 3);
    assert_eq!(report.files[1].confirmed_lines, 1);
    assert_eq!(
        report.files[0].effects,
        Effects {
            pending_added: 2,
            ..Effects::default()
        }
    );
    assert_eq!(
        report.files[1].effects,
        Effects {
            inserted: 3,
            pending_resolved: 2,
            ..Effects::default()
        }
    );
    assert_eq!(
        report.effects(),
        Effects {
            inserted: 3,
            pending_added: 2,
            pending_resolved: 2,
            ..Effects::default()
        }
    );
}

#[test]
fn a_new_closure_refines_only_the_measured_member_that_stays_pending() {
    let run = Run::new();
    run.append(STEP);
    let bind = |_, kind| {
        Some(match kind {
            Kind::StepEnd => member(A),
            Kind::TurnEnd => closed(&[A, B]),
            _ => panic!("unexpected record: {kind:?}"),
        })
    };
    assert_effects(
        &run.sync("coverage", bind),
        1,
        Effects {
            pending_added: 1,
            ..Effects::default()
        },
    );
    let through = run.append(&format!("{CLOSE}{CLOSE}"));
    let closure = run.sync("coverage", bind);
    let db = run.open();
    assert_eq!(db.cursor("kimi", "coverage").unwrap(), through);
    assert!(db.get("kimi", A).unwrap().is_none());
    assert!(db.get("kimi", B).unwrap().is_none());
    drop(db);
    assert_effects(
        &closure,
        2,
        Effects {
            pending_updated: 1,
            ..Effects::default()
        },
    );
    assert_effects(&run.sync("coverage-replay", bind), 3, Effects::default());

    run.append(&terminal(20));
    assert_effects(
        &run.sync("coverage", |_, kind| {
            assert_eq!(kind, Kind::StepEnd);
            Some(member(B))
        }),
        1,
        Effects {
            inserted: 2,
            pending_resolved: 1,
            ..Effects::default()
        },
    );
    let db = run.open();
    assert_eq!(db.get("kimi", A).unwrap().unwrap().tokens.output, Some(7));
    assert_eq!(db.get("kimi", B).unwrap().unwrap().tokens.output, Some(20));
}

#[test]
fn a_pending_alias_and_first_conflict_refine_evidence_but_isolation_counts_inserts() {
    let run = Run::new();
    run.append(&format!("{}{}", terminal(10), terminal(20)));
    let bind = |at, kind| {
        Some(match kind {
            Kind::StepEnd if at == 0 => member(A),
            Kind::StepEnd => Binding::Member {
                turn: identity("other-turn"),
                step: identity(B),
            },
            Kind::UsageRecord => member(A),
            _ => panic!("unexpected record: {kind:?}"),
        })
    };
    assert_effects(
        &run.sync("isolation", bind),
        2,
        Effects {
            pending_added: 2,
            ..Effects::default()
        },
    );
    let conflict = terminal(21);
    run.append(&format!("{ALIAS}{ALIAS}{conflict}"));
    let changed = run.sync("isolation", bind);
    let db = run.open();
    assert!(db.get("kimi", A).unwrap().is_none());
    assert!(db.get("kimi", B).unwrap().is_none());
    assert_eq!(db.kimi_deferred_count().unwrap(), 1);
    drop(db);
    assert_eq!(changed.files[0].flagged_lines, 1);
    assert_effects(
        &changed,
        3,
        Effects {
            pending_updated: 2,
            isolated_added: 1,
            ..Effects::default()
        },
    );

    let replay = run.sync("isolation-replay", bind);
    assert_eq!(replay.files[0].flagged_lines, 1);
    assert_effects(&replay, 5, Effects::default());
    assert_eq!(run.open().kimi_deferred_count().unwrap(), 1);

    run.append(&conflict);
    let repeated_at_new_offset = run.sync("isolation", bind);
    assert_eq!(repeated_at_new_offset.files[0].flagged_lines, 1);
    assert_effects(
        &repeated_at_new_offset,
        1,
        Effects {
            isolated_added: 1,
            ..Effects::default()
        },
    );
    assert_eq!(run.open().kimi_deferred_count().unwrap(), 2);

    run.append(CLOSE);
    assert_effects(
        &run.sync("isolation", |_, kind| {
            assert_eq!(kind, Kind::TurnEnd);
            Some(closed(&[A]))
        }),
        1,
        Effects {
            inserted: 1,
            pending_resolved: 1,
            ..Effects::default()
        },
    );
    let db = run.open();
    let a = db.get("kimi", A).unwrap().unwrap();
    assert_eq!(a.raw_model.as_deref(), Some("trusted-model"));
    assert_eq!(a.tokens.output, Some(10));
    assert!(db.get("kimi", B).unwrap().is_none());
}
