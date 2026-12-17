use super::*;
use agent_usage_monitor::sync::{Source, sync_once_with_clock};
use std::time::{Duration, UNIX_EPOCH};

fn pass(run: &Run, files: &mut [SelectedFile<'_>], ms: u64) -> agent_usage_monitor::sync::Report {
    sync_once_with_clock(&run.ledger(), files, || {
        UNIX_EPOCH + Duration::from_millis(ms)
    })
}

#[test]
fn last_success_survives_reopen_and_only_advances_for_fully_read_sources() {
    let run = Run::new();
    run.put("wire.jsonl", row(WIRE, 2));
    run.put("chosen.jsonl", &codex_pair());
    assert_eq!(
        run.ledger().last_sync_success_ms(Source::Kimi).unwrap(),
        None
    );
    let one = pass(
        &run,
        &mut [run.kimi("wire.jsonl", "k"), run.codex("chosen.jsonl", "c")],
        1000,
    );
    assert_eq!(
        (
            one.kimi.last_success_ms,
            one.codex.last_success_ms,
            one.claude.last_success_ms
        ),
        (Some(1000), Some(1000), None)
    );
    let db = run.ledger();
    let revision = db.source_revision("codex").unwrap();
    let history = db.historical_revision().unwrap();
    drop(db);
    run.put("partial.jsonl", row(MESSAGES, 4).trim_end());
    let two = pass(
        &run,
        &mut [
            run.kimi("wire.jsonl", "k"),
            run.kimi("missing/wire.jsonl", "sibling"),
            run.codex("chosen.jsonl", "c"),
            run.claude("partial.jsonl", "tail"),
        ],
        2000,
    );
    assert_eq!(two.kimi.status(), Status::Incomplete);
    assert_eq!(two.kimi.last_success_ms, Some(1000));
    assert_eq!(two.claude.status(), Status::Incomplete);
    assert_eq!(two.claude.last_success_ms, None);
    assert_eq!(two.codex.confirmed_lines(), 0);
    assert_eq!(two.codex.last_success_ms, Some(2000));
    let three = pass(&run, &mut [run.codex("chosen.jsonl", "c")], 1500);
    assert_eq!(
        three.codex.last_success_ms,
        Some(2000),
        "a slow pass or clock rollback cannot overwrite a newer completion"
    );
    assert_eq!(three.kimi.status(), Status::NotSelected);
    assert_eq!(three.kimi.last_success_ms, Some(1000));
    let db = run.ledger();
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), Some(2000));
    assert_eq!(db.last_sync_success_ms(Source::Claude).unwrap(), None);
    assert_eq!(db.source_revision("codex").unwrap(), revision);
    assert_eq!(db.historical_revision().unwrap(), history);
}

#[test]
fn completion_metadata_failure_preserves_prior_success_and_never_erases_real_commits() {
    let run = Run::new();
    run.put("chosen.jsonl", &codex_pair());
    let mut selected = [run.codex("chosen.jsonl", "first")];
    assert_eq!(
        pass(&run, &mut selected, 100).codex.last_success_ms,
        Some(100)
    );
    let ro = Ledger::open_dashboard_readonly(&run.0.join("usage.sqlite3"))
        .unwrap()
        .unwrap();
    let denied = sync_once_with_clock(&ro, &mut selected, || UNIX_EPOCH + Duration::from_secs(1));
    assert_eq!(denied.codex.files[0].outcome, Outcome::ReadThrough);
    assert_eq!(denied.codex.status(), Status::Incomplete);
    assert_eq!(
        denied.codex.completion_failure,
        Some(Failure::LedgerReadOnly)
    );
    assert_eq!(denied.codex.last_success_ms, Some(100));
    drop(ro);
    run.put(
        "other.jsonl",
        &codex_pair().replace("synthetic-response-c", "new-response"),
    );
    let invalid = sync_once_with_clock(
        &run.ledger(),
        &mut [run.codex("other.jsonl", "other")],
        || UNIX_EPOCH - Duration::from_millis(1),
    );
    assert_eq!(invalid.codex.effects().inserted, 1);
    assert_eq!(
        invalid.codex.completion_failure,
        Some(Failure::InvalidClock)
    );
    assert_eq!(invalid.codex.status(), Status::Incomplete);
    assert_eq!(invalid.codex.last_success_ms, Some(100));
    assert!(run.ledger().get("codex", "new-response").unwrap().is_some());
    let retry = pass(&run, &mut [run.codex("other.jsonl", "other")], 3000);
    assert_eq!(retry.codex.effects(), Default::default());
    assert_eq!(retry.codex.last_success_ms, Some(3000));
}

#[test]
fn flagged_lines_cannot_advance_the_success_time_even_after_a_clean_sibling_batch() {
    let run = Run::new();
    run.put("good.jsonl", &codex_pair());
    let _ = pass(&run, &mut [run.codex("good.jsonl", "good")], 100);
    run.put(
        "with-gap.jsonl",
        &format!(
            "{}bad\n{}",
            row(ROLLOUT, 1),
            row(ROLLOUT, 3).replace("synthetic-response-c", "separate")
        ),
    );
    let report = pass(
        &run,
        &mut [
            run.codex("good.jsonl", "good"),
            run.codex("with-gap.jsonl", "gap"),
        ],
        200,
    );
    assert_eq!(report.codex.status(), Status::Incomplete);
    assert_eq!(report.codex.effects().inserted, 1);
    assert_eq!(report.codex.effects().isolated_added, 1);
    assert_eq!(report.codex.last_success_ms, Some(100));
    assert_eq!(
        run.ledger().last_sync_success_ms(Source::Codex).unwrap(),
        Some(100)
    );
}
