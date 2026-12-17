use serde::Deserialize;

use super::{Fact, Meter, Role, SyncError, Usage, id, invalid};
use crate::{json_object::Object, kimi::valid_identifier, pricing::Tokens};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PayloadField {
    Usage,
    TokenUsage,
}

/// Attests a current, non-inherited response under a source-wide stable ID. The two
/// fields may share this ID only for the same call, with reasoning included in output.
pub struct PayloadEvidence {
    pub field: PayloadField,
    pub thread: String,
    pub response: String,
    /// A reported turn must match. An omitted one may be supplied by explicit evidence.
    pub turn: Option<String>,
    /// Only true for a full input count that includes all cache buckets.
    pub input_is_total: bool,
    /// False for receipt timestamps, which must not displace a completion time.
    pub timestamp_is_completion: bool,
}

#[derive(Deserialize)]
struct Record {
    payload: Object<Details>,
}

#[derive(Deserialize)]
struct Details {
    response_id: String,
    turn_id: Option<String>,
    model: Option<String>,
    usage: Option<Object<Usage>>,
    token_usage: Option<Object<Usage>>,
}

pub(super) fn decode(
    line: &str,
    thread: &str,
    time: Option<i64>,
    evidence: PayloadEvidence,
) -> Result<(String, Fact), SyncError> {
    let Object(Record {
        payload: Object(data),
    }) = serde_json::from_str(line).map_err(|_| invalid("invalid_codex_payload"))?;
    if evidence.thread != thread
        || evidence.response != data.response_id
        || data.turn_id.is_some() && data.turn_id != evidence.turn
        || evidence
            .turn
            .as_deref()
            .is_some_and(|t| !valid_identifier(t))
    {
        return Err(invalid("codex_payload_identity_mismatch"));
    }
    let usage = match (evidence.field, data.usage, data.token_usage) {
        (PayloadField::Usage, Some(Object(usage)), None)
        | (PayloadField::TokenUsage, None, Some(Object(usage))) => usage,
        _ => return Err(invalid("ambiguous_codex_payload")),
    };
    let nested_cache = usage.input_tokens_details.and_then(|d| d.0.cached_tokens);
    if usage
        .reasoning_output_tokens
        .is_some_and(|n| n > usage.output_tokens)
        || usage
            .cached_input_tokens
            .zip(nested_cache)
            .is_some_and(|(a, b)| a != b)
    {
        return Err(invalid("inconsistent_codex_payload_buckets"));
    }
    let tokens = Tokens {
        total_input: usage.input_tokens.filter(|_| evidence.input_is_total),
        cache_read: usage.cached_input_tokens.or(nested_cache),
        output: Some(usage.output_tokens),
        ..Tokens::default()
    };
    let (known, complete) = tokens
        .known_total()
        .map_err(|_| invalid("invalid_codex_payload_usage"))?;
    if complete && usage.total_tokens.is_some_and(|n| n != known) {
        return Err(invalid("inconsistent_codex_payload_total"));
    }
    let model = data.model.filter(|m| m.is_ascii() && valid_identifier(m));
    Ok((
        id(data.response_id)?,
        Fact::Meter(Meter {
            role: Role::Response,
            thread: thread.into(),
            turn: evidence.turn,
            output: usage.output_tokens,
            occurred_at_ms: time.filter(|_| evidence.timestamp_is_completion),
            total_input: tokens.total_input,
            cache_read: tokens.cache_read,
            model,
            segment: None,
        }),
    ))
}
