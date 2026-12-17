use std::io;

use chrono::DateTime;
use serde::Deserialize;

use crate::{
    json_object::Object,
    kimi::{valid_identifier, wire_file},
    ledger::Ledger,
    pricing::Tokens,
};

use super::{Evidence, Fact, Input, Progress, Snapshot, SyncError};

const SOURCE: &str = "claude";

/// Replay one bounded batch from an explicit file. Evidence is requested by a completed
/// line's starting byte offset, never for a partial tail or an already committed prefix.
pub fn replay_file(
    ledger: &Ledger,
    input: Input<'_>,
    evidence: impl FnMut(u64) -> Option<Evidence>,
) -> Result<Progress, SyncError> {
    sync_batch(ledger, input, wire_file::Window::default(), evidence).map(|r| r.progress)
}

pub(crate) fn sync_batch(
    ledger: &Ledger,
    input: Input<'_>,
    mut window: wire_file::Window<'_>,
    mut evidence: impl FnMut(u64) -> Option<Evidence>,
) -> Result<wire_file::Receipt, SyncError> {
    if !valid_identifier(input.stream) {
        return Err(SyncError::Input(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid stream key",
        )));
    }
    let revision = ledger.source_revision(SOURCE).map_err(SyncError::Ledger)?;
    let previous = ledger
        .claude_checkpoint(input.stream)
        .map_err(SyncError::Ledger)?;
    let batch = wire_file::read_batch(
        input.root,
        input.relative_jsonl,
        previous.as_ref(),
        wire_file::Selection::Jsonl,
        &mut window,
    )?;
    let mut receipt = batch.receipt(previous.as_ref());
    if !batch.lines.is_empty() {
        let facts = batch
            .lines
            .into_iter()
            .map(|line| {
                let offset = line.offset;
                line.bytes
                    .ok_or_else(|| invalid("claude_line_too_large"))
                    .and_then(|bytes| decode(&bytes, || evidence(offset)))
                    .map(|fact| (offset, fact))
                    .map_err(|err| err.at_line(offset))
            })
            .collect::<Result<Vec<_>, _>>()?;
        receipt.effects = ledger
            .commit_claude(
                input.stream,
                revision,
                previous.as_ref(),
                &batch.next,
                &facts,
            )
            .map_err(SyncError::Ledger)?;
    }
    Ok(receipt)
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    message: Option<Object<Message>>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    usage: Option<Object<Usage>>,
}

#[derive(Deserialize)]
struct Usage {
    input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl Usage {
    fn into_tokens(self) -> Option<Tokens> {
        [
            self.input_tokens,
            self.cache_read_input_tokens,
            self.cache_creation_input_tokens,
            self.output_tokens,
        ]
        .iter()
        .any(Option::is_some)
        .then_some(Tokens {
            new_input: self.input_tokens,
            cache_read: self.cache_read_input_tokens,
            cache_write: self.cache_creation_input_tokens,
            output: self.output_tokens,
            total_input: None,
        })
    }
}

fn decode(bytes: &[u8], evidence: impl FnOnce() -> Option<Evidence>) -> Result<Fact, SyncError> {
    // Validate even the bytes serde will skip, without keeping ignored fields.
    let line = std::str::from_utf8(bytes).map_err(|_| invalid("invalid_claude_record"))?;
    let Object(Envelope {
        kind,
        timestamp,
        request_id,
        message,
    }) = serde_json::from_str(line).map_err(|_| invalid("invalid_claude_record"))?;
    let Some(Object(Message { id, model, usage })) = message else {
        return Ok(Fact::Ignore);
    };
    if kind.as_deref() != Some("assistant") {
        return if usage.is_none() {
            Ok(Fact::Ignore)
        } else {
            Err(invalid("unsupported_claude_usage"))
        };
    }
    let (tokens, stamp, association) = match (usage, evidence()) {
        (None, None) => return Ok(Fact::Ignore),
        (None, Some(Evidence::Proof { association })) => {
            return Ok(Fact::Proof {
                association: required_id(
                    Some(association),
                    "missing_or_invalid_claude_association",
                )?,
                request_id: required_id(request_id, "missing_or_invalid_claude_request_id")?,
                message_id: required_id(id, "invalid_claude_message_id")?,
            });
        }
        (Some(Object(usage)), Some(Evidence::Snapshot { stamp, association })) => {
            let tokens = usage
                .into_tokens()
                .filter(|tokens| tokens.known_total().is_ok())
                .ok_or_else(|| invalid("invalid_claude_usage"))?;
            (tokens, stamp, association)
        }
        (Some(_), Some(Evidence::Proof { .. })) => return Err(invalid("metered_claude_proof")),
        _ => return Err(invalid("missing_or_invalid_claude_evidence")),
    };
    let data = Snapshot {
        stamp,
        tokens,
        model: model.filter(|label| label.is_ascii() && valid_identifier(label)),
        occurred_at_ms: timestamp
            .and_then(|timestamp| DateTime::parse_from_rfc3339(&timestamp).ok())
            .map(|time| time.timestamp_millis()),
    };
    match (id, association) {
        (Some(message_id), None) if valid_identifier(&message_id) => {
            Ok(Fact::Snapshot { message_id, data })
        }
        (Some(_), None) => Err(invalid("invalid_claude_message_id")),
        (Some(_), Some(_)) => Err(invalid("unexpected_claude_association")),
        (None, association) => Ok(Fact::Fragment {
            association: required_id(association, "missing_or_invalid_claude_association")?,
            request_id: required_id(request_id, "missing_or_invalid_claude_request_id")?,
            data,
        }),
    }
}

fn required_id(value: Option<String>, reason: &'static str) -> Result<String, SyncError> {
    value
        .filter(|id| valid_identifier(id))
        .ok_or_else(|| invalid(reason))
}

fn invalid(reason: &'static str) -> SyncError {
    SyncError::Input(io::Error::new(io::ErrorKind::InvalidData, reason))
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        fs,
        io::{ErrorKind, Write},
        path::{Path, PathBuf},
        sync::atomic::{AtomicUsize, Ordering},
    };

    use crate::{
        claude::{Evidence, Input, Progress, Stage, Stamp, SyncError, replay_file},
        ledger::Ledger,
        pricing::Tokens,
    };

    const SNAPSHOTS: &str = include_str!("../../../tests/fixtures/claude/snapshots.jsonl");
    const STREAM: &str = "claude-input-test";
    const FILE: &str = "snapshots.jsonl";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let base = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .join(".work/native");
            fs::create_dir_all(&base).unwrap();
            loop {
                let root = base.join(format!(
                    "claude-input-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed),
                ));
                match fs::create_dir(&root) {
                    Ok(()) => return Self(root),
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create replay directory: {error}"),
                }
            }
        }

        fn open(&self) -> Ledger {
            Ledger::open(self.0.join("usage.sqlite3")).unwrap()
        }

        fn append(&self, file: &str, text: &str) {
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.0.join(file))
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }

        fn input<'a>(&'a self, file: &'a str, stream: &'a str) -> Input<'a> {
            Input {
                root: &self.0,
                relative_jsonl: Path::new(file),
                stream,
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Err(error) = fs::remove_dir_all(&self.0)
                && !std::thread::panicking()
            {
                panic!("remove replay directory: {error}");
            }
        }
    }

    #[test]
    fn a_torn_cache_only_row_cannot_get_evidence_until_completed() {
        let files = Scratch::new();
        let line = SNAPSHOTS.lines().nth(3).unwrap();
        let (start, end) = line.split_at(line.len() - 2);
        files.append(FILE, start);
        {
            let ledger = files.open();
            let progress = replay_file(&ledger, files.input(FILE, STREAM), |_| {
                panic!("an incomplete line must not get evidence")
            })
            .unwrap();
            assert_eq!(
                progress,
                Progress {
                    from: 0,
                    through: 0,
                    complete_lines: 0,
                    partial_tail: true
                }
            );
        }
        files.append(FILE, end);
        files.append(FILE, "\r\n");
        let through = line.len() as u64 + 2;
        let stamp = Stamp {
            stage: Stage::Terminal,
            revision: 1,
        };
        {
            let ledger = files.open();
            let progress = replay_file(&ledger, files.input(FILE, STREAM), |offset| {
                assert_eq!(offset, 0);
                Some(Evidence::Snapshot {
                    stamp,
                    association: None,
                })
            })
            .unwrap();
            assert_eq!(
                progress,
                Progress {
                    from: 0,
                    through,
                    complete_lines: 1,
                    partial_tail: false
                }
            );
        }
        let ledger = files.open();
        assert_eq!(ledger.cursor("claude", STREAM).unwrap(), through);
        let row = ledger.get("claude", "msg_fixture_cache").unwrap().unwrap();
        assert_eq!(
            row.tokens,
            Tokens {
                new_input: Some(0),
                cache_read: Some(8),
                cache_write: Some(0),
                output: Some(0),
                total_input: None
            }
        );
        assert_eq!(row.raw_model.as_deref(), Some("fixture-model"));
        assert_eq!(row.occurred_at_ms, Some(1_735_689_600_000));
    }

    #[test]
    fn an_unkeyed_snapshot_needs_explicit_evidence_before_advancing() {
        let files = Scratch::new();
        let line = SNAPSHOTS.split_inclusive('\n').next().unwrap();
        files.append(FILE, line);
        let stamp = Stamp {
            stage: Stage::Terminal,
            revision: 1,
        };
        {
            let ledger = files.open();
            for supplied in [
                None,
                Some(Evidence::Snapshot {
                    stamp,
                    association: None,
                }),
            ] {
                let mut supplied = supplied;
                let result = replay_file(&ledger, files.input(FILE, STREAM), |_| supplied.take());
                assert!(
                    matches!(result, Err(SyncError::Input(error)) if error.kind() == ErrorKind::InvalidData)
                );
                assert_eq!(ledger.cursor("claude", STREAM).unwrap(), 0);
                assert_eq!(ledger.claude_pending_count().unwrap(), 0);
            }
        }
        {
            let ledger = files.open();
            replay_file(&ledger, files.input(FILE, STREAM), |offset| {
                assert_eq!(offset, 0);
                Some(Evidence::Snapshot {
                    stamp,
                    association: Some("unlinked-usage".into()),
                })
            })
            .unwrap();
        }
        let ledger = files.open();
        assert_eq!(ledger.cursor("claude", STREAM).unwrap(), line.len() as u64);
        assert_eq!(ledger.claude_pending_count().unwrap(), 1);
    }

    #[test]
    fn an_attested_proof_does_not_link_a_different_group_with_the_same_request() {
        let files = Scratch::new();
        let late = include_str!("../../../tests/fixtures/claude/late-evidence.jsonl");
        let proof = late.split_inclusive('\n').next().unwrap();
        files.append("late-evidence.jsonl", proof);
        {
            let ledger = files.open();
            let mut last_offset = None;
            replay_file(
                &ledger,
                files.input("late-evidence.jsonl", "late"),
                |offset| {
                    assert_eq!(last_offset.replace(offset), None);
                    Some(Evidence::Proof {
                        association: "other-group".into(),
                    })
                },
            )
            .unwrap();
            assert_eq!(last_offset, Some(0));
        }
        let fragment = SNAPSHOTS.split_inclusive('\n').next().unwrap();
        files.append(FILE, fragment);
        {
            let ledger = files.open();
            assert!(
                ledger
                    .get("claude", "msg_fixture_independent")
                    .unwrap()
                    .is_none()
            );
            replay_file(&ledger, files.input(FILE, STREAM), |_| {
                Some(Evidence::Snapshot {
                    stamp: Stamp {
                        stage: Stage::Terminal,
                        revision: 1,
                    },
                    association: Some("unlinked-usage".into()),
                })
            })
            .unwrap();
        }
        let ledger = files.open();
        assert_eq!(ledger.cursor("claude", "late").unwrap(), proof.len() as u64);
        assert_eq!(ledger.claude_pending_count().unwrap(), 1);
        assert!(
            ledger
                .get("claude", "msg_fixture_independent")
                .unwrap()
                .is_none()
        );
    }
}
