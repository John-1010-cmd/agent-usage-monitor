use std::{io, path::Path};

#[path = "payload.rs"]
mod payload;
pub use payload::{PayloadEvidence, PayloadField};

use chrono::DateTime;
use serde::{Deserialize, Serialize};

use crate::{
    json_object::Object,
    kimi::{Checkpoint, Progress, SyncError, valid_identifier, wire_file},
    ledger::Ledger,
    pricing::Tokens,
};

#[derive(Clone, Copy)]
pub struct Input<'a> {
    pub root: &'a Path,
    pub relative_jsonl: &'a Path,
    /// Identifies a physical file generation, never a billable call.
    pub stream: &'a str,
}

/// Trusted interpretation of one *already completed* source line. Provides identities and
/// scope, never token values, model names, timestamps or a client-version capability claim.
pub enum Binding {
    Response,
    Payload(PayloadEvidence),
    Boundary {
        key: String,
    },
    Count {
        last: Option<Last>,
        total: Option<Total>,
    },
}

pub enum Last {
    Paired { key: String, response: String },
    Independent { key: String },
}

pub enum Total {
    Checkpoint {
        key: String,
    },
    /// The caller attests comparable, disjoint intervals; absence of a coverage list is not an empty list.
    Interval {
        key: String,
        baseline: String,
        continuity: Continuity,
        covered_responses: Option<Vec<String>>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Continuity {
    SameThread,
    /// The two stable endpoint keys themselves are independently attested as a fork.
    AttestedFork {
        parent_thread: String,
    },
    /// Both named task-completion observations must have been read under their respective sessions.
    Boundaries {
        parent: String,
        child: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Stream {
    pub file: Checkpoint,
    pub thread: String,
    pub segment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Role {
    Response,
    Paired(String),
    Independent,
    Checkpoint,
    Interval {
        baseline: String,
        continuity: Continuity,
        covered_responses: Option<Vec<String>>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Fact {
    Meter(Meter),
    Boundary { thread: String, turn: String },
    Fork { parent: String },
}

impl Fact {
    pub(crate) fn fork_key(thread: &str) -> String {
        // '@' is outside the set of valid caller-supplied observation keys.
        format!("@fork:{thread}")
    }

    fn fork(thread: &str, parent: String) -> Result<(String, Self), SyncError> {
        if parent == thread {
            return Err(invalid("codex_self_fork"));
        }
        Ok((
            Self::fork_key(thread),
            Self::Fork {
                parent: id(parent)?,
            },
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Meter {
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    pub segment: Option<String>,
    pub role: Role,
    pub output: u64,
    pub occurred_at_ms: Option<i64>,
    pub model: Option<String>,
    pub total_input: Option<u64>,
    pub cache_read: Option<u64>,
}

impl Meter {
    pub(crate) fn tokens(&self, output: u64) -> Tokens {
        let mut tokens = Tokens {
            output: Some(output),
            ..Tokens::default()
        };
        if !matches!(self.role, Role::Checkpoint | Role::Interval { .. }) {
            tokens.total_input = self.total_input;
            tokens.cache_read = self.cache_read;
        }
        tokens
    }
}

/// One bounded batch from an explicitly selected JSONL under `root`. A caller must provide
/// evidence for recognized usage; an unclassified count is never implicitly independent.
/// Unmapped payload.usage and payload.token_usage reject the batch rather than advance its cursor.
pub fn replay_file(
    ledger: &Ledger,
    input: Input<'_>,
    binding: impl FnMut(u64) -> Option<Binding>,
) -> Result<Progress, SyncError> {
    sync_batch(ledger, input, wire_file::Window::default(), binding).map(|r| r.progress)
}

pub(crate) fn sync_batch(
    ledger: &Ledger,
    input: Input<'_>,
    window: wire_file::Window<'_>,
    binding: impl FnMut(u64) -> Option<Binding>,
) -> Result<wire_file::Receipt, SyncError> {
    read_and_commit(ledger, input, window, binding, |_, _| Ok(None), false)
}

impl Input<'_> {
    pub(crate) fn sync_alpha(
        self,
        ledger: &Ledger,
        window: wire_file::Window<'_>,
        proof: impl FnMut(&str, Option<&str>) -> Result<Option<Binding>, SyncError>,
    ) -> Result<wire_file::Receipt, SyncError> {
        read_and_commit(ledger, self, window, |_| None, proof, false)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn sync_reviewed(
        self,
        ledger: &Ledger,
        window: wire_file::Window<'_>,
        auxiliary_only: bool,
        proof: impl FnMut(&str, Option<&str>) -> Result<Option<Binding>, SyncError>,
    ) -> Result<wire_file::Receipt, SyncError> {
        read_and_commit(ledger, self, window, |_| None, proof, auxiliary_only)
    }
}

fn read_and_commit(
    ledger: &Ledger,
    input: Input<'_>,
    mut window: wire_file::Window<'_>,
    mut binding: impl FnMut(u64) -> Option<Binding>,
    mut proof: impl FnMut(&str, Option<&str>) -> Result<Option<Binding>, SyncError>,
    auxiliary_only: bool,
) -> Result<wire_file::Receipt, SyncError> {
    if !valid_identifier(input.stream) {
        return Err(invalid("invalid_codex_stream"));
    }
    let revision = ledger.source_revision("codex").map_err(SyncError::Ledger)?;
    let previous = ledger
        .codex_checkpoint(input.stream)
        .map_err(SyncError::Ledger)?;
    let checkpoint = previous.as_ref().map(|s| &s.file);
    let batch = wire_file::read_batch(
        input.root,
        input.relative_jsonl,
        checkpoint,
        wire_file::Selection::Jsonl,
        &mut window,
    )?;
    let mut receipt = batch.receipt(checkpoint);
    if !batch.lines.is_empty() {
        let mut thread = previous.as_ref().map(|s| s.thread.clone());
        let mut segment = previous.as_ref().and_then(|s| s.segment.clone());
        let mut facts = Vec::new();
        let mut gaps = Vec::new();
        for line in batch.lines {
            let decoded = line
                .bytes
                .as_deref()
                .ok_or("line_too_large")
                .and_then(|bytes| {
                    let text = std::str::from_utf8(bytes).map_err(|_| "invalid_record")?;
                    serde_json::from_str::<Object<Envelope>>(text)
                        .map(|Object(record)| (text, record))
                        .map_err(|_| "invalid_record")
                });
            match decoded {
                Ok((text, record)) => {
                    let attested =
                        proof(text, thread.as_deref()).map_err(|err| err.at_line(line.offset))?;
                    decode(
                        text,
                        record,
                        &mut thread,
                        segment.as_deref(),
                        || attested.or_else(|| binding(line.offset)),
                        &mut facts,
                        auxiliary_only,
                    )
                    .map_err(|err| err.at_line(line.offset))?;
                }
                Err(reason) => {
                    use std::fmt::Write;
                    let mut digest = String::with_capacity(64);
                    for byte in line.prefix_digest {
                        write!(&mut digest, "{byte:02x}").unwrap();
                    }
                    segment = Some(digest);
                    gaps.push((line.offset, reason));
                }
            }
        }
        let next = Stream {
            file: batch.next,
            thread: thread.ok_or_else(|| invalid("missing_codex_session"))?,
            segment,
        };
        let batch = crate::ledger::PreparedBatch::Codex {
            revision,
            previous,
            next,
            facts,
            gaps,
        };
        (receipt.flagged_lines, receipt.effects) = ledger
            .commit_file_batch(input.stream, batch, window)
            .map_err(SyncError::Ledger)?;
    }
    Ok(receipt)
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    timestamp: Option<String>,
    payload: Option<Object<Payload>>,
    response: Option<Object<Response>>,
    usage: Option<serde::de::IgnoredAny>,
    token_usage: Option<serde::de::IgnoredAny>,
}
#[derive(Default, Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    forked_from_id: Option<String>,
    session_id: Option<String>,
    thread_id: Option<String>,
    response_id: Option<String>,
    info: Option<Object<Info>>,
    turn_id: Option<String>,
    usage: Option<serde::de::IgnoredAny>,
    token_usage: Option<serde::de::IgnoredAny>,
}
#[derive(Deserialize)]
struct Info {
    last_token_usage: Option<Object<Usage>>,
    total_token_usage: Option<Object<Usage>>,
}
#[derive(Deserialize)]
struct Response {
    id: String,
    status: String,
    model: Option<String>,
    usage: Object<Usage>,
}
#[derive(Deserialize)]
struct Usage {
    output_tokens: u64,
    reasoning_output_tokens: Option<u64>,
    input_tokens: Option<u64>,
    input_tokens_details: Option<Object<InputDetails>>,
    cached_input_tokens: Option<u64>,
    total_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct InputDetails {
    cached_tokens: Option<u64>,
}

fn id(value: String) -> Result<String, SyncError> {
    if valid_identifier(&value) {
        Ok(value)
    } else {
        Err(invalid("invalid_codex_identity"))
    }
}
fn invalid(reason: &'static str) -> SyncError {
    SyncError::Input(io::Error::new(io::ErrorKind::InvalidData, reason))
}

pub(crate) enum PreviewLine {
    Decoded {
        facts: Vec<(String, Fact)>,
        unbound_last: bool,
    },
    Unbound {
        count: bool,
    },
    Invalid,
}

pub(crate) fn preview_line(
    text: &str,
    thread: &mut Option<String>,
    segment: Option<&str>,
    binding: impl FnOnce() -> Option<Binding>,
) -> PreviewLine {
    let Ok(Object(record)) = serde_json::from_str::<Object<Envelope>>(text) else {
        return PreviewLine::Invalid;
    };
    preview_record(text, record, thread, segment, binding)
}

impl PreviewLine {
    pub(crate) fn review(
        text: &str,
        thread: &mut Option<String>,
        independent: &[PayloadEvidence],
    ) -> Self {
        let Ok(Object(record)) = serde_json::from_str::<Object<Envelope>>(text) else {
            // An unreadable envelope could have replaced the session header.
            *thread = None;
            return Self::Invalid;
        };
        let payload = record.payload.as_ref().map(|p| &p.0);
        if thread.is_none() && record.kind != "session_meta" {
            let count = record.kind == "event_msg"
                && payload.and_then(|p| p.kind.as_deref()) == Some("token_count");
            if count
                || record.kind == "response.completed"
                || payload.is_some_and(|p| p.usage.is_some() || p.token_usage.is_some())
            {
                return Self::Unbound { count };
            }
        }
        let proof = payload.and_then(|p| p.independent_binding(thread.as_deref()?, independent));
        preview_record(text, record, thread, None, || proof)
    }
}

impl Payload {
    fn independent_binding(
        &self,
        thread: &str,
        independent: &[PayloadEvidence],
    ) -> Option<Binding> {
        let field = match (&self.usage, &self.token_usage) {
            (Some(_), None) => PayloadField::Usage,
            (None, Some(_)) => PayloadField::TokenUsage,
            _ => return None,
        };
        let turn = self.turn_id.as_deref()?;
        let response = self.response_id.as_deref()?;
        if !valid_identifier(turn) || !valid_identifier(response) {
            return None;
        }
        let mut matches = independent.iter().filter(|proof| {
            proof.thread == thread
                && proof.turn.as_deref() == Some(turn)
                && proof.response == response
                && proof.field == field
        });
        let proof = matches.next()?;
        if matches.any(|other| {
            other.input_is_total != proof.input_is_total
                || other.timestamp_is_completion != proof.timestamp_is_completion
        }) {
            return None;
        }
        Some(Binding::Payload(PayloadEvidence {
            field,
            thread: thread.into(),
            turn: Some(turn.into()),
            response: response.into(),
            input_is_total: proof.input_is_total,
            timestamp_is_completion: proof.timestamp_is_completion,
        }))
    }
}

fn preview_record(
    text: &str,
    record: Envelope,
    thread: &mut Option<String>,
    segment: Option<&str>,
    binding: impl FnOnce() -> Option<Binding>,
) -> PreviewLine {
    let payload = record.payload.as_ref().map(|p| &p.0);
    let count = record.kind == "event_msg"
        && payload.and_then(|p| p.kind.as_deref()) == Some("token_count");
    let header = record.kind == "session_meta";
    let info = payload.and_then(|p| p.info.as_ref());
    let has_last = info.is_some_and(|i| i.0.last_token_usage.is_some());
    let mut facts = Vec::new();
    let mut missing = false;
    let mut unbound_last = false;
    let decoded = decode(
        text,
        record,
        thread,
        segment,
        || {
            let proof = binding();
            missing = proof.is_none();
            unbound_last =
                count && has_last && matches!(proof, Some(Binding::Count { last: None, .. }));
            proof
        },
        &mut facts,
        false,
    );
    if header && decoded.is_err() {
        *thread = None;
    }
    match decoded {
        Ok(()) => PreviewLine::Decoded {
            facts,
            unbound_last,
        },
        Err(_) if missing => PreviewLine::Unbound { count },
        Err(_) => PreviewLine::Invalid,
    }
}

fn decode(
    line: &str,
    record: Envelope,
    thread: &mut Option<String>,
    segment: Option<&str>,
    binding: impl FnOnce() -> Option<Binding>,
    facts: &mut Vec<(String, Fact)>,
    auxiliary_only: bool,
) -> Result<(), SyncError> {
    let payload = record.payload.map(|p| p.0).unwrap_or_default();
    let count = record.kind == "event_msg" && payload.kind.as_deref() == Some("token_count");
    // A binding proves one meter, never that a second or misplaced meter
    // can be discarded. Apply this before binding in both review and replay.
    if record.usage.is_some()
        || record.token_usage.is_some()
        || (payload.usage.is_some() && payload.token_usage.is_some())
        || (record.response.is_some() && record.kind != "response.completed")
        || (!count
            && payload
                .info
                .as_ref()
                .is_some_and(|i| i.0.last_token_usage.is_some() || i.0.total_token_usage.is_some()))
    {
        return Err(invalid("ambiguous_codex_meter"));
    }
    let response_payload = payload.usage.is_some() || payload.token_usage.is_some();
    if record.kind == "session_meta" || count || response_payload {
        let expected = if record.kind == "session_meta" {
            payload.id.as_deref()
        } else {
            thread.as_deref()
        };
        if [payload.session_id.as_deref(), payload.thread_id.as_deref()]
            .into_iter()
            .flatten()
            .any(|reported| Some(reported) != expected)
        {
            return Err(invalid("codex_session_mismatch"));
        }
    }
    let time = record
        .timestamp
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|dt| dt.timestamp_millis());
    if response_payload {
        if matches!(
            record.kind.as_str(),
            "session_meta" | "turn_context" | "response.completed"
        ) || record.response.is_some()
            || payload.info.is_some()
            || matches!(
                payload.kind.as_deref(),
                Some("token_count" | "task_complete")
            )
        {
            return Err(invalid("ambiguous_codex_meter"));
        }
        let thread = thread
            .as_deref()
            .ok_or_else(|| invalid("missing_codex_session"))?;
        let Some(Binding::Payload(evidence)) = binding() else {
            return Err(invalid("unmapped_codex_meter"));
        };
        facts.push(payload::decode(line, thread, time, evidence)?);
        return Ok(());
    }
    if record.kind == "session_meta" {
        let next = id(payload.id.ok_or_else(|| invalid("missing_codex_session"))?)?;
        if thread.as_ref().is_some_and(|t| t != &next) {
            return Err(invalid("conflicting_codex_session"));
        }
        if let Some(parent) = payload.forked_from_id {
            facts.push(Fact::fork(&next, parent)?);
        }
        *thread = Some(next);
        return Ok(());
    }
    let thread = thread
        .as_deref()
        .ok_or_else(|| invalid("missing_codex_session"))?;
    let mut measure =
        |key: String, role: Role, usage: &Usage, model: Option<String>| -> Result<(), SyncError> {
            let response = role == Role::Response;
            let cache_read = if response {
                usage
                    .input_tokens_details
                    .as_ref()
                    .and_then(|d| d.0.cached_tokens)
            } else {
                usage.cached_input_tokens
            };
            let tokens = Tokens {
                output: Some(usage.output_tokens),
                total_input: usage.input_tokens,
                cache_read,
                ..Tokens::default()
            };
            let (known, complete) = tokens
                .known_total()
                .map_err(|_| invalid("invalid_codex_usage"))?;
            if complete && usage.total_tokens.is_some_and(|reported| reported != known) {
                return Err(invalid("inconsistent_codex_total"));
            }
            if let Role::Interval {
                continuity: Continuity::AttestedFork { parent_thread },
                ..
            } = &role
            {
                facts.push(Fact::fork(thread, parent_thread.clone())?);
            }
            facts.push((
                id(key)?,
                Fact::Meter(Meter {
                    thread: thread.into(),
                    turn: None,
                    segment: if matches!(&role, Role::Checkpoint | Role::Interval { .. }) {
                        segment.map(str::to_owned)
                    } else {
                        None
                    },
                    role,
                    output: usage.output_tokens,
                    occurred_at_ms: time,
                    model,
                    total_input: usage.input_tokens,
                    cache_read,
                }),
            ));
            Ok(())
        };
    if record.kind == "response.completed" {
        let Some(Object(response)) = record.response else {
            return Err(invalid("invalid_codex_response"));
        };
        if response.status != "completed" || !matches!(binding(), Some(Binding::Response)) {
            return Err(invalid("unproven_codex_response"));
        }
        let model = response
            .model
            .filter(|m| m.is_ascii() && valid_identifier(m));
        measure(response.id, Role::Response, &response.usage.0, model)?;
    } else if record.kind == "event_msg" && payload.kind.as_deref() == Some("task_complete") {
        match binding() {
            None => (),
            Some(Binding::Boundary { key }) => {
                let turn = id(payload
                    .turn_id
                    .ok_or_else(|| invalid("missing_codex_turn"))?)?;
                facts.push((
                    id(key)?,
                    Fact::Boundary {
                        thread: thread.into(),
                        turn,
                    },
                ));
            }
            Some(_) => return Err(invalid("invalid_codex_boundary")),
        }
    } else if count {
        // Only the separately reviewed native response-only profile can
        // classify token_count as auxiliary. Envelope and session checks
        // above still apply and no interval or baseline is fabricated.
        if auxiliary_only {
            return Ok(());
        }
        let Some(Binding::Count { last, total }) = binding() else {
            return Err(invalid("unproven_codex_count"));
        };
        if let Some(reported) = &payload.response_id
            && let Some(last) = &last
            && !matches!(last, Last::Paired { response, .. } if response == reported)
        {
            return Err(invalid("codex_count_response_mismatch"));
        }
        if last.is_none() && total.is_none() {
            return Err(invalid("empty_codex_count_scope"));
        }
        let info = payload
            .info
            .ok_or_else(|| invalid("invalid_codex_count"))?
            .0;
        if let Some(last) = last {
            let (key, role) = match last {
                Last::Paired { key, response } => (key, Role::Paired(id(response)?)),
                Last::Independent { key } => (key, Role::Independent),
            };
            measure(
                key,
                role,
                &info
                    .last_token_usage
                    .ok_or_else(|| invalid("missing_codex_last_usage"))?
                    .0,
                None,
            )?;
        }
        if let Some(total) = total {
            let (key, role) = match total {
                Total::Checkpoint { key } => (key, Role::Checkpoint),
                Total::Interval {
                    key,
                    baseline,
                    continuity,
                    covered_responses,
                } => {
                    let valid_proof = match &continuity {
                        Continuity::SameThread => true,
                        Continuity::AttestedFork { parent_thread } => {
                            valid_identifier(parent_thread)
                        }
                        Continuity::Boundaries { parent, child } => {
                            parent != child
                                && [parent, child].iter().all(|id| {
                                    valid_identifier(id) && *id != &key && *id != &baseline
                                })
                        }
                    };
                    if !valid_proof
                        || !valid_identifier(&baseline)
                        || baseline == key
                        || covered_responses.as_ref().is_some_and(|ids| {
                            ids.len() > 1024
                                || ids.iter().any(|id| {
                                    !valid_identifier(id) || id == &key || id == &baseline
                                })
                        })
                    {
                        return Err(invalid("invalid_codex_interval_scope"));
                    }
                    (
                        key,
                        Role::Interval {
                            baseline,
                            continuity,
                            covered_responses,
                        },
                    )
                }
            };
            measure(
                key,
                role,
                &info
                    .total_token_usage
                    .ok_or_else(|| invalid("missing_codex_cumulative_usage"))?
                    .0,
                None,
            )?;
        }
    }
    Ok(())
}
