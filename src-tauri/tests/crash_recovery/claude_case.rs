use std::{fs, path::Path};

use super::inputs::File;
use crate::{
    claude::{Stage, Stamp},
    ledger::{Ledger, Row},
    pricing::Tokens,
};

pub(super) const MERGE: &str = "msg_fixture_merge";

pub(super) fn check(rows: &[Row], stamp: Option<Stamp>, pending: usize, committed: bool) {
    assert_eq!(rows.len(), if committed { 2 } else { 1 });
    assert_eq!(pending, usize::from(committed));
    let main = rows.iter().find(|row| row.key == MERGE).unwrap();
    assert_eq!(main.source, "claude");
    assert_eq!(
        main.tokens,
        Tokens {
            new_input: Some(10),
            cache_read: Some(8),
            output: committed.then_some(7),
            ..Tokens::default()
        }
    );
    assert!(main.charge.is_none());
    assert_eq!(
        stamp,
        Some(if committed {
            Stamp {
                stage: Stage::Terminal,
                revision: 3,
            }
        } else {
            Stamp {
                stage: Stage::Partial,
                revision: 2,
            }
        })
    );
    if committed {
        let cache = rows
            .iter()
            .find(|row| row.key == "msg_fixture_cache")
            .unwrap();
        assert_eq!(
            cache.tokens,
            Tokens {
                new_input: Some(0),
                cache_read: Some(8),
                cache_write: Some(0),
                output: Some(0),
                total_input: None
            }
        );
        assert_eq!(cache.charge.as_ref().unwrap().total, "0.0000016");
        assert!(cache.pricing_audit.as_ref().unwrap().frozen);
    }
}

pub(super) fn resolve_after_source_removed(ledger: &Ledger, root: &Path) {
    fs::remove_file(root.join(File::Claude.name())).unwrap();
    let proof = File::Proof;
    fs::write(root.join(proof.name()), &proof.text()[..proof.end(1)]).unwrap();
    proof.read(ledger, root, "proof").unwrap();
    assert_eq!(ledger.claude_pending_count().unwrap(), 0);
    let rows = ledger.events_between(i64::MIN, i64::MAX).unwrap();
    assert_eq!(rows.len(), 3);
    let released = ledger
        .get("claude", "msg_fixture_independent")
        .unwrap()
        .unwrap();
    assert_eq!(
        released.tokens,
        Tokens {
            new_input: Some(10),
            cache_read: Some(8),
            output: Some(7),
            ..Tokens::default()
        }
    );
    assert!(released.charge.is_none());
    assert_eq!(
        rows.iter().map(|r| r.tokens.output.unwrap()).sum::<u64>(),
        14
    );
}
