//! Offline App and IDE adapter. The only accepted wire contract is a
//! project-owned synthetic, independent response. It says nothing about the
//! Google clients' transcript formats and grants no permission to open them.
use std::{io, path::Path};

use chrono::DateTime;
use serde::{Deserialize, Deserializer, Serialize, de::IgnoredAny};

use crate::{
    json_object::Object,
    kimi::{Checkpoint, Progress, SyncError, valid_identifier, wire_file},
    ledger::{Candidate, Ledger, PreparedBatch},
    monitor::displayable_model,
    pricing::Tokens,
    sync::Source,
};

#[derive(Clone, Copy)]
pub struct Input<'a> {
    pub source: Source,
    pub root: &'a Path,
    pub relative_jsonl: &'a Path,
    /// File generation only. Independent response identity comes from Binding.
    pub stream: &'a str,
}

/// A trusted caller attests a *single* completed response with a stable,
/// source-wide ID at the supplied byte offset. Neither a conversation total
/// nor a parent aggregate over children qualifies for this attestation.
#[derive(Clone)]
pub struct Binding {
    pub conversation_id: String,
    pub response_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stream {
    pub file: Checkpoint,
    pub conversation_id: String,
}

#[derive(Clone)]
pub(crate) struct Batch {
    pub source: Source,
    pub revision: u64,
    pub previous: Option<Stream>,
    pub next: Stream,
    pub events: Vec<Candidate>,
}

// An absent bucket is unknown. Nulls and non-integers are malformed. Reject
// additional fields rather than silently accepting a cumulative usage dialect.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Usage {
    #[serde(default, deserialize_with = "present")]
    new_input: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    cache_read: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    cache_write: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    total_input: Option<u64>,
    output: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Response {
    #[serde(rename = "type")]
    kind: String,
    source: String,
    conversation_id: String,
    response_id: String,
    #[serde(default, deserialize_with = "present")]
    timestamp: Option<String>,
    #[serde(default, deserialize_with = "present")]
    model_name: Option<String>,
    usage: Object<Usage>,
    // The synthetic privacy fixtures deliberately carry values here.
    // Skip at parse time. Neither the prepared batch nor an error includes them.
    #[serde(rename = "content")]
    _content: Option<IgnoredAny>,
    #[serde(rename = "toolArguments")]
    _tool_arguments: Option<IgnoredAny>,
}

fn invalid() -> SyncError {
    SyncError::Input(io::ErrorKind::InvalidData.into())
}

pub(crate) fn decode(
    source: Source,
    text: &str,
    proof: Option<Binding>,
) -> Result<Candidate, SyncError> {
    let proof = proof.ok_or_else(invalid)?;
    if !source.is_antigravity() || text.len() > wire_file::MAX_LINE_BYTES {
        return Err(invalid());
    }
    let Object(record) = serde_json::from_str::<Object<Response>>(text).map_err(|_| invalid())?;
    if record.kind != "aum.antigravity.response.v1"
        || record.source != source.name()
        || !valid_identifier(&record.conversation_id)
        || !valid_identifier(&record.response_id)
        || record.conversation_id != proof.conversation_id
        || record.response_id != proof.response_id
        || record
            .model_name
            .as_deref()
            .is_some_and(|name| !displayable_model(name))
    {
        return Err(invalid());
    }
    let occurred_at_ms = record
        .timestamp
        .map(|time| DateTime::parse_from_rfc3339(&time).map(|t| t.timestamp_millis()))
        .transpose()
        .map_err(|_| invalid())?;
    let Object(usage) = record.usage;
    let tokens = Tokens {
        new_input: usage.new_input,
        cache_read: usage.cache_read,
        cache_write: usage.cache_write,
        total_input: usage.total_input,
        output: Some(usage.output),
    }
    .normalized()
    .map_err(|_| invalid())?;
    tokens.known_total().map_err(|_| invalid())?;
    Ok(Candidate {
        key: record.response_id.clone(),
        response: Some(record.response_id),
        session: Some(record.conversation_id),
        raw_model: record.model_name,
        occurred_at_ms,
        revision: 1,
        tokens,
        price: None,
    })
}

/// Commit at most one bounded batch. A rejected or unbound line blocks
/// this entire batch, with no saved raw text and no cursor advancement.
pub fn sync_file(
    ledger: &Ledger,
    input: Input<'_>,
    binding: impl FnMut(u64) -> Option<Binding>,
) -> Result<Progress, SyncError> {
    sync_batch(ledger, input, wire_file::Window::default(), binding).map(|r| r.progress)
}

// Direct Rust selections can bypass discovery and split a client path at
// any component. Reject known wrong roots before opening the file, while
// retaining explicitly selected flat, isolated fixtures.
fn wrong_client(path: &Path, source: Source) -> bool {
    use std::ffi::OsStr;

    let other = match source {
        Source::AntigravityApp => "antigravity-ide",
        Source::AntigravityIde => "antigravity",
        _ => return true,
    };
    path.ancestors().any(|part| {
        let Some(name) = part.file_name() else {
            return false;
        };
        name.eq_ignore_ascii_case(OsStr::new("antigravity-cli"))
            || ((part == path || name.eq_ignore_ascii_case(OsStr::new("brain")))
                && part
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|parent| parent.eq_ignore_ascii_case(OsStr::new(other))))
    })
}

pub(crate) fn sync_batch(
    ledger: &Ledger,
    input: Input<'_>,
    mut window: wire_file::Window<'_>,
    mut binding: impl FnMut(u64) -> Option<Binding>,
) -> Result<wire_file::Receipt, SyncError> {
    let source = input.source;
    let full_path = input.root.join(input.relative_jsonl);
    if !valid_identifier(input.stream)
        || !input.relative_jsonl.ends_with("transcript.jsonl")
        || wrong_client(&full_path, source)
    {
        return Err(SyncError::Input(io::ErrorKind::InvalidInput.into()));
    }
    let revision = ledger
        .source_revision(source.name())
        .map_err(SyncError::Ledger)?;
    let previous = ledger
        .antigravity_checkpoint(source, input.stream)
        .map_err(SyncError::Ledger)?;
    let folder = if full_path.ends_with(".system_generated/logs/transcript.jsonl") {
        Some(
            full_path
                .ancestors()
                .nth(3)
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .ok_or_else(invalid)?,
        )
    } else {
        None
    };
    if let (Some(name), Some(state)) = (folder, &previous)
        && name != state.conversation_id
    {
        return Err(SyncError::Input(io::ErrorKind::InvalidInput.into()));
    }
    let checkpoint = previous.as_ref().map(|s| &s.file);
    let wire = wire_file::read_batch(
        input.root,
        input.relative_jsonl,
        checkpoint,
        wire_file::Selection::Jsonl,
        &mut window,
    )?;
    let mut receipt = wire.receipt(checkpoint);
    if wire.lines.is_empty() {
        return Ok(receipt);
    }
    let mut identity = previous.as_ref().map(|s| s.conversation_id.clone());
    let mut events = Vec::with_capacity(wire.lines.len());
    for line in wire.lines {
        let rejected = || invalid().at_line(line.offset);
        let bytes = line.bytes.as_deref().ok_or_else(rejected)?;
        let text = std::str::from_utf8(bytes).map_err(|_| rejected())?;
        let event =
            decode(source, text, binding(line.offset)).map_err(|e| e.at_line(line.offset))?;
        let conversation = event.session.as_deref().ok_or_else(rejected)?;
        if folder.is_some_and(|name| name != conversation)
            || identity.as_deref().is_some_and(|id| id != conversation)
        {
            return Err(rejected());
        }
        identity.get_or_insert_with(|| conversation.to_owned());
        events.push(event);
    }
    let next = Stream {
        file: wire.next,
        conversation_id: identity.ok_or_else(invalid)?,
    };
    let batch = PreparedBatch::Antigravity(Batch {
        source,
        revision,
        previous,
        next,
        events,
    });
    (receipt.flagged_lines, receipt.effects) = ledger
        .commit_file_batch(input.stream, batch, window)
        .map_err(SyncError::Ledger)?;
    Ok(receipt)
}
