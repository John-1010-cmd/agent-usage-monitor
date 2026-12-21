use super::*;
use agent_usage_monitor::{
    kimi::nested::{Evidence, Profile, Step, TimeUnit},
    preview,
    sync::Source,
};

const WIRE_SAMPLE: &str = include_str!("../fixtures/preview/wire.jsonl");
const CODEX_SAMPLE: &str = include_str!("../fixtures/preview/rollout.jsonl");

fn profile() -> Profile<'static> {
    Profile {
        session: "example",
        time: TimeUnit::Unknown,
        input_other_is_new: false,
        stream_is_generation: false,
    }
}

fn step() -> Step {
    Step {
        agent: "worker".into(),
        turn_id: "turn".into(),
        message_id: "msg".into(),
        uuid: "step-a".into(),
    }
}

fn terminal(_: u64) -> Option<Evidence> {
    Some(Evidence::Independent(step()))
}

fn wire<'a>(run: &'a Run, stream: &'a str) -> kimi::WireInput<'a> {
    kimi::WireInput {
        sessions_root: &run.0,
        relative_wire: Path::new("wire.jsonl"),
        stream,
    }
}

fn codex_file<'a>(run: &'a Run, stream: &'a str) -> SelectedFile<'a> {
    let header_len = row(CODEX_SAMPLE, 1).len() as u64;
    SelectedFile::codex(
        codex::Input {
            root: &run.0,
            relative_jsonl: Path::new("rollout.jsonl"),
            stream,
        },
        move |offset| {
            Some(codex::Binding::Payload(codex::PayloadEvidence {
                thread: "preview-thread".into(),
                response: if offset == header_len { "r-a" } else { "r-b" }.into(),
                field: codex::PayloadField::Usage,
                turn: None,
                input_is_total: true,
                timestamp_is_completion: false,
            }))
        },
    )
}

#[test]
fn replayed_codex_prefix_is_not_new_even_when_a_different_response_has_equal_tokens() {
    let run = Run::new();
    let header = row(CODEX_SAMPLE, 1);
    let first = row(CODEX_SAMPLE, 3);
    let second = first.replace("r-a", "r-b");
    let prefix = [header, first].concat();
    run.put("rollout.jsonl", &prefix);
    let first_sync = sync_once(&run.ledger(), &mut [codex_file(&run, "first")]);
    assert_eq!(first_sync.codex.effects().inserted, 1);
    run.put("rollout.jsonl", &format!("{prefix}{second}"));
    let db = run.ledger();
    let old = db.get("codex", "r-a").unwrap().unwrap();
    let plan = preview::file(&db, codex_file(&run, "rescan")).unwrap();
    assert_eq!(plan.report().confirmed_lines, 3);
    assert_eq!(plan.changes().len(), 1);
    let expected = plan.changes()[0].after.as_ref().unwrap();
    assert_eq!(expected.key, "r-b");
    assert_eq!(expected.tokens.known_total().unwrap(), (73, true));
    assert_eq!(expected.tokens.cache_read, Some(48));
    assert_eq!(db.cursor("codex", "rescan").unwrap(), 0);
    assert!(db.get("codex", "r-b").unwrap().is_none());
    let output = sync_once(&db, &mut [codex_file(&run, "rescan")]);
    assert_eq!(&output.codex.files[0], plan.report());
    let reopened = run.ledger();
    assert_eq!(reopened.get("codex", "r-a").unwrap().unwrap(), old);
    assert_eq!(
        reopened.get("codex", "r-b").unwrap().as_ref(),
        Some(expected)
    );
    let retry = preview::file(&reopened, codex_file(&run, "rescan")).unwrap();
    assert_eq!(retry.report().confirmed_lines, 0);
    assert!(retry.changes().is_empty());
    assert_eq!(
        retry.report().through,
        Some((prefix.len() + second.len()) as u64)
    );
}

#[test]
fn read_only_ledger_can_preview_but_cannot_claim_a_successful_commit() {
    let run = Run::new();
    run.put("wire.jsonl", row(WIRE_SAMPLE, 2));
    drop(run.ledger());
    let file = run.0.join("usage.sqlite3");
    let before = fs::read(&file).unwrap();
    let db = Ledger::open_dashboard_readonly(&file).unwrap().unwrap();
    let plan = preview::file(
        &db,
        SelectedFile::kimi_nested(wire(&run, "readonly"), profile(), terminal),
    )
    .unwrap();
    assert_eq!(plan.changes().len(), 1);
    assert_eq!(plan.confirm().unwrap_err(), Failure::LedgerReadOnly);
    assert_eq!(db.cursor("kimi", "readonly").unwrap(), 0);
    assert!(db.last_sync_success_ms(Source::Kimi).unwrap().is_none());
    assert_eq!(fs::read(file).unwrap(), before);
}

#[test]
fn a_concurrent_commit_during_rehearsal_does_not_publish_a_stale_row_diff() {
    let run = Run::new();
    let db = run.ledger();
    run.put("wire.jsonl", row(WIRE_SAMPLE, 2));
    run.put("other.jsonl", &codex_pair());
    let selection = SelectedFile::kimi_nested(wire(&run, "worker"), profile(), |_| {
        let sync = sync_once(&run.ledger(), &mut [run.codex("other.jsonl", "other")]);
        assert_eq!(sync.codex.status(), Status::ReadThrough);
        terminal(0)
    });
    assert_eq!(preview::file(&db, selection).err(), Some(Failure::Conflict));
    assert_eq!(db.source_revision("kimi").unwrap(), 0);
    assert_eq!(
        db.get("codex", "synthetic-response-c")
            .unwrap()
            .unwrap()
            .first_ingest_seq,
        1
    );
}

#[test]
fn a_changed_file_during_rehearsal_is_rejected_before_a_plan_is_issued() {
    let run = Run::new();
    let db = run.ledger();
    let raw = row(WIRE_SAMPLE, 2);
    run.put("wire.jsonl", raw);
    let selected = SelectedFile::kimi_nested(wire(&run, "write"), profile(), |_| {
        run.put("wire.jsonl", &raw.replace("step-a", "step-b"));
        terminal(0)
    });
    assert_eq!(
        preview::file(&db, selected).err(),
        Some(Failure::FileChanged)
    );
    assert_eq!(db.cursor("kimi", "write").unwrap(), 0);
    assert_eq!(db.source_revision("kimi").unwrap(), 0);
}

#[test]
fn oversized_rehearsals_never_authorize_a_partial_plan() {
    let run = Run::new();
    let db = run.ledger();
    for raw in [
        "x".repeat(1024 * 1024 + 1),
        "{\"type\":\"other\"}\n".repeat(1025),
    ] {
        run.put("wire.jsonl", &raw);
        let select = SelectedFile::kimi_nested(wire(&run, "big"), profile(), terminal);
        assert_eq!(
            preview::file(&db, select).err(),
            Some(Failure::PreviewLimit)
        );
        assert_eq!(db.cursor("kimi", "big").unwrap(), 0);
    }
}

#[test]
fn later_rejected_batch_cannot_leave_a_committed_prefix_and_retry_is_all_or_nothing() {
    let run = Run::new();
    let db = run.ledger();
    let prefix = format!(
        "{}{}",
        row(WIRE_SAMPLE, 2),
        "{\"type\":\"other\"}\n".repeat(255)
    );
    run.put("wire.jsonl", &format!("{prefix}{}", row(WIRE_SAMPLE, 1)));
    let select = || {
        SelectedFile::kimi_nested(wire(&run, "many"), profile(), |offset| {
            (offset == 0).then(|| Evidence::Independent(step()))
        })
    };
    assert_eq!(
        preview::file(&db, select()).err(),
        Some(Failure::RecordRejected {
            offset: prefix.len() as u64
        })
    );
    assert_eq!(db.cursor("kimi", "many").unwrap(), 0);
    assert_eq!(db.source_revision("kimi").unwrap(), 0);
    assert_eq!(db.last_sync_success_ms(Source::Kimi).unwrap(), None);
    let ok = format!("{prefix}{}", row(WIRE_SAMPLE, 2));
    run.put("wire.jsonl", &ok);
    let plan = preview::file(
        &db,
        SelectedFile::kimi_nested(wire(&run, "many"), profile(), terminal),
    )
    .unwrap();
    assert_eq!(plan.changes().len(), 1);
    assert_eq!(plan.report().confirmed_lines, 257);
    let report = plan.confirm().unwrap();
    assert_eq!(report.effects().inserted, 1);
    assert_eq!(report.status(), Status::ReadThrough);
    assert_eq!(db.cursor("kimi", "many").unwrap(), ok.len() as u64);
    assert_eq!(db.source_revision("kimi").unwrap(), 2);
}

#[test]
fn stale_prefix_or_tail_invalidates_the_entire_preview_even_when_length_or_contents_match() {
    let raw = format!("{}{}", row(WIRE_SAMPLE, 2), "unfinished");
    for mode in ["truncated", "overwrite", "tail", "replacement"] {
        let run = Run::new();
        let db = run.ledger();
        run.put("wire.jsonl", &raw);
        let plan = preview::file(
            &db,
            SelectedFile::kimi_nested(wire(&run, "change"), profile(), terminal),
        )
        .unwrap();
        match mode {
            "truncated" => run.put("wire.jsonl", row(WIRE_SAMPLE, 2)),
            "overwrite" => run.put("wire.jsonl", &raw.replace("step-a", "step-z")),
            "tail" => run.put("wire.jsonl", &raw.replace("unfinished", "UNFINISHED")),
            _ => {
                fs::rename(run.0.join("wire.jsonl"), run.0.join("old")).unwrap();
                run.put("wire.jsonl", &raw);
            }
        }
        assert_eq!(plan.confirm().unwrap_err(), Failure::FileChanged, "{mode}");
        let reopened = run.ledger();
        assert_eq!(reopened.source_revision("kimi").unwrap(), 0);
        assert_eq!(reopened.cursor("kimi", "change").unwrap(), 0);
        assert!(
            reopened
                .get("kimi", &step().key("example"))
                .unwrap()
                .is_none()
        );
        assert!(
            reopened
                .last_sync_success_ms(Source::Kimi)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn a_partial_hint_is_not_consumed_until_its_next_preview_and_only_corrects_the_step() {
    let run = Run::new();
    let first = row(WIRE_SAMPLE, 2);
    let hint = row(WIRE_SAMPLE, 1);
    let initial = format!("{first}{}", &hint[..hint.len() - 1]);
    run.put("wire.jsonl", &initial);
    let db = run.ledger();
    let input = wire(&run, "worker");
    let plan = preview::file(
        &db,
        SelectedFile::kimi_nested(input, profile(), |offset| {
            assert_eq!(offset, 0, "must not bind the unfinished hint");
            terminal(offset)
        }),
    )
    .unwrap();
    assert_eq!(plan.report().outcome, Outcome::AwaitingLine);
    assert_eq!(plan.report().through, Some(first.len() as u64));
    assert_eq!(plan.report().horizon, Some(initial.len() as u64));
    run.put("wire.jsonl", &format!("{first}{hint}"));
    assert_eq!(plan.confirm().unwrap().status(), Status::Incomplete);
    drop(db);
    let db = run.ledger();
    let key = step().key("example");
    let old = db.get("kimi", &key).unwrap().unwrap();
    assert_eq!(old.raw_model, None);
    assert_eq!(db.cursor("kimi", "worker").unwrap(), first.len() as u64);
    assert_eq!(db.last_sync_success_ms(Source::Kimi).unwrap(), None);
    let plan = preview::file(
        &db,
        SelectedFile::kimi_nested(input, profile(), |offset| {
            assert_eq!(offset, first.len() as u64);
            Some(Evidence::ModelFor(step()))
        }),
    )
    .unwrap();
    assert_eq!(plan.report().effects.corrected, 1);
    assert_eq!(plan.changes().len(), 1);
    assert_eq!(plan.changes()[0].before.as_ref(), Some(&old));
    let updated = plan.changes()[0].after.as_ref().unwrap();
    assert_eq!(updated.raw_model.as_deref(), Some("synthetic-hint"));
    assert_eq!(updated.first_ingest_seq, old.first_ingest_seq);
    assert_eq!(updated.tokens, old.tokens);
    assert_eq!(plan.confirm().unwrap().status(), Status::ReadThrough);
    drop(db);
    let actual = run.ledger().get("kimi", &key).unwrap().unwrap();
    assert_eq!(actual.raw_model.as_deref(), Some("synthetic-hint"));
    assert_eq!(actual.first_ingest_seq, old.first_ingest_seq);
    assert_eq!(actual.tokens, old.tokens);
}

#[test]
fn a_changed_ledger_cannot_consume_an_older_preview_even_on_another_source() {
    for external in [false, true] {
        let run = Run::new();
        run.put("wire.jsonl", row(WIRE_SAMPLE, 2));
        run.put("other.jsonl", &codex_pair());
        let db = run.ledger();
        let plan = preview::file(
            &db,
            SelectedFile::kimi_nested(wire(&run, "test"), profile(), terminal),
        )
        .unwrap();
        let other = external.then(|| run.ledger());
        let report = sync_once(
            other.as_ref().unwrap_or(&db),
            &mut [run.codex("other.jsonl", "other")],
        );
        assert_eq!(report.codex.effects().inserted, 1);
        assert_eq!(plan.confirm().unwrap_err(), Failure::Conflict);
        assert_eq!(db.cursor("kimi", "test").unwrap(), 0);
        assert!(db.get("kimi", &step().key("example")).unwrap().is_none());
        assert!(db.last_sync_success_ms(Source::Kimi).unwrap().is_none());
        let fresh = preview::file(
            &db,
            SelectedFile::kimi_nested(wire(&run, "test"), profile(), terminal),
        )
        .unwrap();
        assert_eq!(
            fresh.changes()[0].after.as_ref().unwrap().first_ingest_seq,
            2
        );
        assert_eq!(fresh.confirm().unwrap().effects().inserted, 1);
    }
}

#[test]
fn confirm_uses_the_previewed_evidence_and_leaves_appended_rows_for_next_pass() {
    use std::{cell::Cell, fs::OpenOptions, io::Write};
    let run = Run::new();
    let raw = [row(CODEX_SAMPLE, 1), row(CODEX_SAMPLE, 3)].concat();
    let suffix = row(CODEX_SAMPLE, 3).replace("r-a", "r-b");
    run.put("rollout.jsonl", &raw);
    let db = run.ledger();
    let calls = Cell::new(0);
    let selection = SelectedFile::codex(
        codex::Input {
            root: &run.0,
            relative_jsonl: Path::new("rollout.jsonl"),
            stream: "live",
        },
        |_| {
            calls.set(calls.get() + 1);
            Some(codex::Binding::Payload(codex::PayloadEvidence {
                thread: "preview-thread".into(),
                response: "r-a".into(),
                field: codex::PayloadField::Usage,
                turn: None,
                input_is_total: true,
                timestamp_is_completion: false,
            }))
        },
    );
    let plan = preview::file(&db, selection).unwrap();
    OpenOptions::new()
        .append(true)
        .open(run.0.join("rollout.jsonl"))
        .unwrap()
        .write_all(suffix.as_bytes())
        .unwrap();
    let report = plan.confirm().unwrap();
    assert_eq!(report.status(), Status::Incomplete);
    assert_eq!(report.effects().inserted, 1);
    assert_eq!(calls.get(), 1);
    assert_eq!(db.cursor("codex", "live").unwrap(), raw.len() as u64);
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), None);
    assert!(db.get("codex", "r-a").unwrap().is_some());
    assert!(db.get("codex", "r-b").unwrap().is_none());
    drop(db);
    let db = run.ledger();
    let next = preview::file(&db, codex_file(&run, "live")).unwrap();
    assert_eq!(next.report().confirmed_lines, 1);
    assert_eq!(next.changes()[0].after.as_ref().unwrap().key, "r-b");
    let outcome = next.confirm().unwrap();
    assert_eq!(outcome.status(), Status::ReadThrough);
    assert!(outcome.last_success_ms.is_some());
    drop(db);
    let db = run.ledger();
    assert_eq!(
        db.get("codex", "r-b").unwrap().unwrap().tokens.output,
        Some(9)
    );
    assert_eq!(
        db.cursor("codex", "live").unwrap(),
        (raw.len() + suffix.len()) as u64
    );
    let retry = preview::file(&db, codex_file(&run, "live")).unwrap();
    assert!(retry.changes().is_empty());
    assert_eq!(retry.confirm().unwrap().effects(), Default::default());
}

#[test]
fn multi_preview_late_model_is_a_net_correction_only_if_the_step_already_existed() {
    let run = Run::new();
    run.put("wire.jsonl", row(WIRE_SAMPLE, 2));
    run.put("hints/wire.jsonl", row(WIRE_SAMPLE, 1));
    let steps = || SelectedFile::kimi_nested(wire(&run, "steps"), profile(), terminal);
    let hints = || {
        SelectedFile::kimi_nested(
            kimi::WireInput {
                relative_wire: Path::new("hints/wire.jsonl"),
                ..wire(&run, "hints")
            },
            profile(),
            |_| Some(Evidence::ModelFor(step())),
        )
    };
    let scan = || {
        preview::scan_files(&run.ledger(), vec![steps(), hints()], |_, _| {
            std::ops::ControlFlow::Continue(())
        })
        .unwrap()
        .kimi
    };
    let both = scan();
    assert_eq!(both.files[0].effects.inserted, 1);
    assert_eq!(both.files[1].effects.corrected, 1);
    assert_eq!(both.added.records, 1);
    assert_eq!(both.added.known_tokens, Some(27));
    assert_eq!(both.added.incomplete, 1);
    assert_eq!(both.added.with_model, 1);
    assert_eq!(both.corrected.records, 0);
    let seeded = sync_once(&run.ledger(), &mut [steps()]);
    assert_eq!(seeded.kimi.effects().inserted, 1);
    let later = scan();
    assert_eq!(later.added.known_tokens, None);
    assert_eq!(later.corrected.records, 1);
    assert_eq!(later.corrected.known_tokens, Some(27));
    assert_eq!(later.corrected.with_model, 1);
    let db = run.ledger();
    let key = step().key("example");
    assert_eq!(db.get("kimi", &key).unwrap().unwrap().raw_model, None);
    assert_eq!(
        db.last_sync_success_ms(Source::Kimi).unwrap(),
        seeded.kimi.last_success_ms
    );
    let plan = preview::files(&db, vec![steps(), hints()]).unwrap();
    let diff = plan.totals(Source::Kimi).unwrap();
    assert_eq!(
        (
            diff.added.records,
            diff.corrected_before.with_model,
            diff.corrected_after.with_model
        ),
        (0, 0, 1)
    );
    assert_eq!(diff.corrected_after.known_tokens, Some(27));
    drop(plan);
    let actual = sync_once(&db, &mut [steps(), hints()]);
    assert_eq!(actual.kimi.effects(), later.effects());
    let stored = run.ledger().get("kimi", &key).unwrap().unwrap();
    assert_eq!(stored.tokens.known_total().unwrap(), (27, false));
    assert_eq!(stored.raw_model.as_deref(), Some("synthetic-hint"));
}

#[test]
fn kimi_file_preview_matches_the_strict_sync_row_without_writing_during_preview() {
    let run = Run::new();
    let raw = [row(WIRE_SAMPLE, 2), row(WIRE_SAMPLE, 3)].concat();
    run.put("wire.jsonl", &raw);
    let input = wire(&run, "worker");
    let db = run.ledger();
    let original = fs::read(run.0.join("usage.sqlite3")).unwrap();
    let selection = SelectedFile::kimi_nested(input, profile(), terminal);
    let plan = preview::file(&db, selection).unwrap();
    assert_eq!(plan.report().confirmed_lines, 2);
    assert_eq!(plan.report().effects.inserted, 1);
    assert_eq!(plan.changes().len(), 1);
    let change = &plan.changes()[0];
    assert!(change.before.is_none());
    let expected = change.after.as_ref().unwrap();
    assert_eq!(expected.key, step().key("example"));
    assert_eq!(expected.tokens.cache_read, Some(20));
    assert_eq!(expected.tokens.output, Some(7));
    assert_eq!(expected.tokens.new_input, None);
    assert_eq!(expected.occurred_at_ms, None);
    let sample = preview::kimi(raw.as_bytes(), profile(), |_| terminal(0));
    assert_eq!(sample.known_tokens, Some(27));
    assert_eq!(expected.tokens.known_total().unwrap(), (27, false));
    assert_eq!(db.source_revision("kimi").unwrap(), 0);
    assert_eq!(db.cursor("kimi", "worker").unwrap(), 0);
    assert_eq!(db.last_sync_success_ms(Source::Kimi).unwrap(), None);
    assert!(db.get("kimi", &expected.key).unwrap().is_none());
    assert_eq!(fs::read(run.0.join("usage.sqlite3")).unwrap(), original);
    let actual = sync_once(
        &db,
        &mut [SelectedFile::kimi_nested(input, profile(), terminal)],
    );
    assert_eq!(&actual.kimi.files[0], plan.report());
    let reopened = run.ledger();
    assert_eq!(
        reopened.get("kimi", &expected.key).unwrap().as_ref(),
        Some(expected)
    );
}
