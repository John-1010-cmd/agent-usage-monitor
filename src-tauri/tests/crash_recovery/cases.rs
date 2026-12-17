use std::{fs, io::Write, path::Path};

use super::{
    claude_case,
    inputs::{self, File},
};
use crate::{
    kimi::Progress,
    ledger::{Ledger, Pending, Row},
    pricing::Tokens,
};

const RESPONSE: &str = "synthetic-response-c";
const PAIR: &str = "paired-count";
const BASE: &str = "cumulative";
const STREAM: &str = "live";

pub(super) fn open(root: &Path) -> Ledger {
    Ledger::open(root.join("usage.sqlite3")).unwrap()
}
fn append(root: &Path, file: &str, contents: &str) {
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(root.join(file))
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Case {
    Codex,
    Kimi,
    Claude,
}

impl Case {
    fn file(self) -> File {
        match self {
            Self::Kimi => File::Kimi,
            Self::Codex => File::Codex,
            Self::Claude => File::Claude,
        }
    }
    fn input(self) -> (&'static str, &'static str, usize) {
        let file = self.file();
        let split = match self {
            Self::Kimi => 3,
            Self::Codex => 2,
            Self::Claude => 1,
        };
        (file.name(), file.text(), file.end(split))
    }

    pub(super) fn prepare(self, root: &Path, journal: &str) {
        let ledger = open(root);
        ledger
            .db
            .pragma_update(None, "journal_mode", journal)
            .unwrap();
        assert_eq!(
            ledger
                .db
                .pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
                .unwrap(),
            journal
        );
        ledger.activate_catalog(&inputs::catalog()).unwrap();
        let sources: &[Self] = if self == Self::Claude {
            &[Self::Claude]
        } else {
            &[Self::Kimi, Self::Codex]
        };
        for &side in sources {
            let (file, text, split) = side.input();
            let (prefix, suffix) = text.split_at(split);
            append(root, file, prefix);
            side.ingest(&ledger, root, STREAM);
            append(root, file, suffix);
            if side != self {
                side.ingest(&ledger, root, STREAM);
            }
        }
    }

    pub(super) fn ingest(self, ledger: &Ledger, root: &Path, stream: &str) -> Progress {
        self.file().read(ledger, root, stream).unwrap()
    }

    pub(super) fn state(self, root: &Path) -> State {
        let db = open(root);
        State {
            rows: db.events_between(i64::MIN, i64::MAX).unwrap(),
            cursor: db.cursor(self.file().source(), STREAM).unwrap(),
            revision: db.source_revision(self.file().source()).unwrap(),
            history: db.historical_revision().unwrap(),
            baseline: db.baseline("codex", BASE).unwrap(),
            pending: db.pending("codex", PAIR).unwrap(),
            deferred: db.kimi_deferred_count().unwrap(),
            claude_pending: db.claude_pending_count().unwrap(),
            stamp: db.claude_stamp(claude_case::MERGE).unwrap(),
        }
    }

    pub(super) fn check_without_notice(self, root: &Path) {
        use crate::{
            dashboard::{Mode, Reply, Request, Source},
            dashboard_data::DashboardData,
        };
        if self == Self::Claude {
            return;
        } // Claude is not in the desktop history view.
        let data = DashboardData::new(root.join("usage.sqlite3"));
        let Reply::Ready { data: page, .. } = data
            .read(&Request {
                mode: Mode::Local,
                source: Source::All,
                page: 1,
                snapshot: None,
            })
            .unwrap()
        else {
            panic!("committed history missing");
        };
        let summary = page.summary;
        assert_eq!(
            (
                summary.records,
                summary.priced_records,
                summary.incomplete_token_records
            ),
            (3, 2, 1)
        );
        assert_eq!(summary.known_tokens, "290");
        assert_eq!(summary.known_cost_usd.as_deref(), Some("0.002"));
    }

    pub(super) fn finish(self, root: &Path) {
        if self == Self::Claude {
            claude_case::resolve_after_source_removed(&open(root), root);
        }
    }

    pub(super) fn check(self, state: &State, committed: bool) {
        let (_, text, split) = self.input();
        assert_eq!(
            state.cursor,
            if committed { text.len() } else { split } as u64
        );
        if self == Self::Claude {
            assert_eq!(state.history, u64::from(committed));
            return claude_case::check(&state.rows, state.stamp, state.claude_pending, committed);
        }
        let kimi_done = self != Self::Kimi || committed;
        let codex_done = self != Self::Codex || committed;
        assert_eq!(state.deferred, usize::from(kimi_done));
        assert_eq!(state.history, u64::from(kimi_done));
        let kimi_rows: &[(&str, u64, &str)] = if kimi_done {
            &[("step-a", 120, "0.0012"), ("step-b", 80, "0.0008")]
        } else {
            &[("fallback", 200, "0.002")]
        };
        assert_eq!(state.rows.len(), kimi_rows.len() + usize::from(codex_done));
        for &(key, output, dollars) in kimi_rows {
            let row = state
                .rows
                .iter()
                .find(|r| r.source == "kimi" && r.key == key)
                .unwrap();
            assert_eq!(row.session.as_deref(), Some("synthetic-kimi-session"));
            assert_eq!(row.response.as_deref(), kimi_done.then_some(key));
            assert_eq!(
                row.tokens,
                Tokens {
                    new_input: Some(0),
                    cache_read: Some(0),
                    cache_write: Some(0),
                    output: Some(output),
                    total_input: None
                }
            );
            assert_eq!(row.charge.as_ref().unwrap().total, dollars);
            assert_eq!(row.price.as_ref().unwrap().version, "crash-fixture-v1");
            assert!(row.pricing_audit.as_ref().unwrap().frozen);
        }
        if codex_done {
            let row = state
                .rows
                .iter()
                .find(|r| r.source == "codex" && r.key == RESPONSE)
                .unwrap();
            assert_eq!(row.response.as_deref(), Some(RESPONSE));
            assert_eq!(
                row.tokens,
                Tokens {
                    output: Some(90),
                    ..Tokens::default()
                }
            );
            assert!(row.charge.is_none());
            assert_eq!(state.baseline, Some(90));
            assert!(state.pending.is_none());
        } else {
            assert!(state.baseline.is_none());
            assert_eq!(
                state.pending,
                Some(Pending {
                    cumulative_output: 90,
                    dependency_key: RESPONSE.into()
                })
            );
        }
        if committed {
            assert_eq!(
                state
                    .rows
                    .iter()
                    .map(|row| row.tokens.output.unwrap())
                    .sum::<u64>(),
                290
            );
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct State {
    pub rows: Vec<Row>,
    pub cursor: u64,
    pub revision: u64,
    history: u64,
    baseline: Option<u64>,
    pending: Option<Pending>,
    deferred: usize,
    stamp: Option<crate::claude::Stamp>,
    claude_pending: usize,
}
