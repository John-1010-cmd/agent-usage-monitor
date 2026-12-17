//! Real file adapters in a disposable process; only fault injection uses the writer connection.
mod cases;
mod claude_case;
#[path = "../support/ac1_inputs.rs"]
mod inputs;
mod process;

use crate as app;

use cases::{Case, open};
use process::{Scratch, at_gate};

const BEFORE: &str = "before-commit";

fn arm_commit_gate(ledger: &super::Ledger, cut: &'static str) {
    use std::sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    };
    let seen = Arc::new(AtomicU8::new(0));
    let writes = Arc::clone(&seen);
    ledger
        .db
        .update_hook(Some(move |_, db: &str, table: &str, _| {
            if db == "main" {
                let bit = match table {
                    "usage_events" => 1,
                    "ingest_cursors" => 2,
                    _ => return,
                };
                writes.fetch_or(bit, Ordering::SeqCst);
            }
        }));
    ledger.db.commit_hook(Some(move || {
        // Reject an unrelated/partial transaction: neither can serve as the tested cut.
        if seen.swap(0, Ordering::SeqCst) != 3 {
            return true;
        }
        if cut == BEFORE {
            process::gate(BEFORE);
        }
        false
    }));
}

fn exercise(case: Case, cut: &'static str) {
    if let Some(root) = process::worker_root() {
        let ledger = open(&root);
        arm_commit_gate(&ledger, cut);
        let progress = case.ingest(&ledger, &root, "live");
        assert!(progress.complete_lines > 0);
        if cut == AFTER {
            process::gate(AFTER);
        }
        process::notify_caller();
        return;
    }
    for journal in ["delete", "wal"] {
        let reference = Scratch::new();
        let actual = Scratch::new();
        case.prepare(&reference.0, journal);
        case.prepare(&actual.0, journal);
        let old = case.state(&actual.0);
        case.check(&old, false);
        assert_eq!(case.state(&reference.0), old);
        at_gate(&reference.0, cut, false);
        let committed = case.state(&reference.0);
        case.check(&committed, true);
        for prior in &old.rows {
            if let Some(kept) = committed
                .rows
                .iter()
                .find(|r| r.key == prior.key && r.source == prior.source)
            {
                assert_eq!(kept.first_ingest_seq, prior.first_ingest_seq);
            }
        }
        assert_eq!(committed.revision, old.revision + 1);
        at_gate(&actual.0, cut, true);
        let durable = if cut == BEFORE { &old } else { &committed };
        if cut == AFTER {
            case.check_without_notice(&actual.0);
        }
        assert_eq!(
            &case.state(&actual.0),
            durable,
            "new connection after SIGKILL ({journal})"
        );
        let retry = case.ingest(&open(&actual.0), &actual.0, "live");
        assert_eq!(
            (retry.from, retry.through),
            (durable.cursor, committed.cursor)
        );
        assert_eq!(retry.complete_lines == 0, cut == AFTER);
        assert_eq!(case.state(&actual.0), committed);
        assert_eq!(
            case.ingest(&open(&actual.0), &actual.0, "live")
                .complete_lines,
            0
        );
        assert_eq!(case.state(&actual.0), committed);
        for root in [&actual.0, &reference.0] {
            assert!(case.ingest(&open(root), root, "rescan").complete_lines > 0);
        }
        let rescanned = case.state(&actual.0);
        assert_eq!(rescanned, case.state(&reference.0));
        let mut expected = committed;
        expected.revision += 1;
        assert_eq!(rescanned, expected);
        case.finish(&actual.0);
    }
}

#[test]
fn codex_before_commit() {
    exercise(Case::Codex, BEFORE);
}

#[test]
fn kimi_replacement_before_commit() {
    exercise(Case::Kimi, BEFORE);
}

#[test]
fn claude_correction_before_commit() {
    exercise(Case::Claude, BEFORE);
}

const AFTER: &str = "committed-before-notice";

#[test]
fn codex_after_commit_before_notice() {
    exercise(Case::Codex, AFTER);
}

#[test]
fn kimi_replacement_after_commit_before_notice() {
    exercise(Case::Kimi, AFTER);
}

#[test]
fn claude_correction_after_commit_before_notice() {
    exercise(Case::Claude, AFTER);
}
