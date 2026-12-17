//! Synthetic identities and coverage for the AC1-01 inputs. Measurements come from the files.
use std::path::Path;

use super::app::{
    catalog::{Catalog, CatalogEntry, Layer, Rule},
    claude::{self, Evidence, Stage, Stamp},
    codex,
    kimi::{self, Progress, SyncError},
    ledger::Ledger,
};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum File {
    Kimi,
    Codex,
    Claude,
    Proof,
}

impl File {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Kimi => "wire.jsonl",
            Self::Codex => "rollout.jsonl",
            Self::Claude => "snapshots.jsonl",
            Self::Proof => "proof.jsonl",
        }
    }
    pub(super) fn source(self) -> &'static str {
        match self {
            Self::Kimi => "kimi",
            Self::Codex => "codex",
            Self::Claude | Self::Proof => "claude",
        }
    }
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::Kimi => include_str!("../fixtures/ac1-01/wire.jsonl"),
            Self::Codex => include_str!("../fixtures/ac1-01/rollout.jsonl"),
            Self::Claude => concat!(
                include_str!("../fixtures/claude/partial.jsonl"),
                include_str!("../fixtures/claude/snapshots.jsonl")
            ),
            Self::Proof => include_str!("../fixtures/claude/late-evidence.jsonl"),
        }
    }
    pub(super) fn end(self, lines: usize) -> usize {
        let mut records = self.text().split_inclusive('\n');
        (0..lines)
            .map(|_| records.next().expect("fixture line").len())
            .sum()
    }
    fn line_at(self, at: u64) -> usize {
        let prefix = &self.text()[..usize::try_from(at).unwrap()];
        assert!(prefix.is_empty() || prefix.ends_with('\n'));
        prefix.lines().count() + 1
    }
    pub(super) fn read(
        self,
        ledger: &Ledger,
        root: &Path,
        stream: &str,
    ) -> Result<Progress, SyncError> {
        let file = Path::new(self.name());
        match self {
            Self::Kimi => kimi::sync_file(
                ledger,
                kimi::WireInput {
                    sessions_root: root,
                    relative_wire: file,
                    stream,
                },
                |at, kind| kimibind(self.line_at(at), kind),
            ),
            Self::Codex => codex::replay_file(
                ledger,
                codex::Input {
                    root,
                    relative_jsonl: file,
                    stream,
                },
                |at| {
                    Some(match self.line_at(at) {
                        2 => codex::Binding::Count {
                            last: Some(codex::Last::Paired {
                                key: "paired-count".into(),
                                response: "synthetic-response-c".into(),
                            }),
                            total: None,
                        },
                        3 => codex::Binding::Response,
                        4 => codex::Binding::Count {
                            last: None,
                            total: Some(codex::Total::Checkpoint {
                                key: "cumulative".into(),
                            }),
                        },
                        _ => panic!("unexpected metering line"),
                    })
                },
            ),
            Self::Claude | Self::Proof => claude::replay_file(
                ledger,
                claude::Input {
                    root,
                    relative_jsonl: file,
                    stream,
                },
                |at| {
                    let (stage, revision, association) = match (self, self.line_at(at)) {
                        (Self::Proof, 1) => {
                            return Some(Evidence::Proof {
                                association: "unlinked-usage".into(),
                            });
                        }
                        (Self::Claude, 1) => (Stage::Partial, 2, None),
                        (Self::Claude, 2) => (Stage::Terminal, 1, Some("unlinked-usage".into())),
                        (Self::Claude, 3) | (Self::Proof, 2) => (Stage::Terminal, 3, None),
                        (Self::Claude, 4) => (Stage::Partial, 1, None),
                        (Self::Claude, 5) => (Stage::Terminal, 1, None),
                        _ => panic!("unexpected evidence request"),
                    };
                    Some(Evidence::Snapshot {
                        stamp: Stamp { stage, revision },
                        association,
                    })
                },
            ),
        }
    }
}

fn kimibind(line: usize, kind: kimi::Kind) -> Option<kimi::Binding> {
    let turn = kimi::Identity {
        key: "fallback".into(),
        session: "synthetic-kimi-session".into(),
        agent: Some("parent".into()),
        parent_agent: None,
    };
    match (line, kind) {
        (1, kimi::Kind::Turn) => Some(kimi::Binding::Fallback(turn)),
        (2 | 3, kimi::Kind::StepEnd) => {
            let (key, agent) = if line == 2 {
                ("step-a", "child-a")
            } else {
                ("step-b", "child-b")
            };
            let step = kimi::Identity {
                key: key.into(),
                session: turn.session.clone(),
                agent: Some(agent.into()),
                parent_agent: turn.agent.clone(),
            };
            Some(kimi::Binding::Member { turn, step })
        }
        (4, kimi::Kind::TurnEnd) => Some(kimi::Binding::Complete {
            turn,
            steps: vec!["step-a".into(), "step-b".into()],
        }),
        (5, kimi::Kind::StepEnd) => None,
        _ => panic!("unexpected wire record {line}: {kind:?}"),
    }
}

pub(super) fn catalog() -> Catalog {
    Catalog {
        version: "crash-fixture-v1".into(),
        entries: ["kimi", "claude"]
            .into_iter()
            .map(|source| CatalogEntry {
                layer: Layer::Builtin,
                source: source.into(),
                model: "fixture-model".into(),
                rule: Rule::Rates(["2", "0.2", "2.5", "10"].map(str::to_owned)),
            })
            .collect(),
        ..Catalog::default()
    }
}
