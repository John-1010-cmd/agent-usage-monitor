//! Explicitly attested loop records. No client version is enabled by this interface.
use std::{fmt::Write, io};

use serde::{Deserialize, de::IgnoredAny};
use sha2::{Digest, Sha256};

use super::{
    Fact, Identity, Measurement, SyncError, WireInput, decode::Scalar, pipeline, valid_identifier,
    wire_file,
};
use crate::{json_object::Object, ledger::Ledger, pricing::Tokens};

#[derive(Clone, Copy)]
pub enum TimeUnit {
    Unknown,
    UnixMilliseconds,
}

/// Assumptions must hold across all replays of the selected session. Output and cache read
/// are independent counts; missing buckets are never implied by this profile.
#[derive(Clone, Copy)]
pub struct Profile<'a> {
    pub session: &'a str,
    pub time: TimeUnit,
    pub input_other_is_new: bool,
    pub stream_is_generation: bool,
}

#[derive(Clone, Eq, PartialEq)]
pub struct Step {
    pub agent: String,
    pub turn_id: String,
    pub message_id: String,
    pub uuid: String,
}

impl Step {
    pub fn key(&self, session: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(b"kimi:loop:v1\0");
        for field in [
            session,
            &self.agent,
            &self.turn_id,
            &self.message_id,
            &self.uuid,
        ] {
            hash.update((field.len() as u64).to_be_bytes());
            hash.update(field.as_bytes());
        }
        let mut key = String::from("loop:");
        for byte in hash.finalize() {
            write!(&mut key, "{byte:02x}").unwrap();
        }
        key
    }

    fn identity(self, session: &str) -> Option<Identity> {
        let valid = [&self.agent, &self.turn_id, &self.message_id, &self.uuid]
            .into_iter()
            .all(|s| valid_identifier(s));
        valid.then(|| Identity {
            key: self.key(session),
            session: session.into(),
            agent: Some(self.agent),
            parent_agent: None,
        })
    }
}

pub enum Evidence {
    /// Exact terminal identity with evidence that this is a separate, non-replayed call.
    Independent(Step),
    /// An externally proven link to exactly one terminal, not an inference from counts or order.
    ModelFor(Step),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelRecord {
    agent_id: String,
    model: Scalar,
    turn_id: Option<String>,
    message_id: Option<String>,
}

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "type")]
    kind: String,
    usage: Option<Object<IgnoredAny>>,
    event: Option<Object<Payload>>,
    payload: Option<Object<Payload>>,
}
#[derive(Deserialize)]
struct Payload {
    usage: Option<IgnoredAny>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoopRecord {
    agent_id: Option<String>,
    time: Option<Scalar>,
    event: Object<Event>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    turn_id: Option<String>,
    message_id: Option<String>,
    uuid: Option<String>,
    usage: Option<Object<Usage>>,
    llm_stream_duration_ms: Option<Scalar>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    input_other: Option<u64>,
    input_cache_read: Option<u64>,
    output: Option<u64>,
}

fn unsigned(value: Option<Scalar>) -> Option<u64> {
    match value {
        Some(Scalar::Unsigned(n)) => Some(n),
        _ => None,
    }
}

pub(crate) fn decode(
    line: &str,
    profile: Profile<'_>,
    evidence: impl FnOnce(super::Kind) -> Option<Evidence>,
) -> Option<Fact> {
    let Object(header) = serde_json::from_str::<Object<Header>>(line).ok()?;
    if header.payload.is_some_and(|p| p.0.usage.is_some())
        || (header.kind != "context.append_loop_event"
            && header.event.is_some_and(|event| event.0.usage.is_some()))
    {
        return None;
    }
    if header.kind == "usage.record" {
        header.usage?;
        let Object(hint) = serde_json::from_str::<Object<ModelRecord>>(line).ok()?;
        let model = super::decode::model_label(Some(hint.model))?;
        let Evidence::ModelFor(target) = evidence(super::Kind::UsageRecord)? else {
            return None;
        };
        if hint.agent_id != target.agent
            || hint.turn_id.is_some_and(|id| id != target.turn_id)
            || hint.message_id.is_some_and(|id| id != target.message_id)
        {
            return None;
        }
        return Some(Fact::Alias {
            turn: None,
            step: target.identity(profile.session)?,
            model,
        });
    }
    if header.usage.is_some() {
        return None;
    }
    if header.kind != "context.append_loop_event" {
        return (!matches!(header.kind.as_str(), "turn" | "step.end" | "turn.end"))
            .then_some(Fact::Ignore);
    }
    let Object(record) = serde_json::from_str::<Object<LoopRecord>>(line).ok()?;
    let event = record.event.0;
    if event.kind != "step.end" {
        return event.usage.is_none().then_some(Fact::Ignore);
    }
    let observed = Step {
        agent: record.agent_id?,
        turn_id: event.turn_id?,
        message_id: event.message_id?,
        uuid: event.uuid?,
    };
    let usage = event.usage?.0;
    let tokens = Tokens {
        new_input: usage.input_other.filter(|_| profile.input_other_is_new),
        cache_read: usage.input_cache_read,
        output: usage.output,
        ..Tokens::default()
    };
    if tokens.new_input.is_none() && tokens.cache_read.is_none() && tokens.output.is_none() {
        return None;
    }
    tokens.known_total().ok()?;
    let Evidence::Independent(expected) = evidence(super::Kind::StepEnd)? else {
        return None;
    };
    if expected != observed {
        return None;
    }
    let occurred_at_ms = match profile.time {
        TimeUnit::Unknown => None,
        TimeUnit::UnixMilliseconds => unsigned(record.time).and_then(|n| i64::try_from(n).ok()),
    };
    Some(Fact::Step {
        turn: None,
        step: observed.identity(profile.session)?,
        usage: Measurement {
            tokens,
            occurred_at_ms,
            model: None,
            generation_ms: unsigned(event.llm_stream_duration_ms)
                .filter(|_| profile.stream_is_generation),
            ttft_ms: None,
        },
    })
}

pub(crate) fn sync_batch(
    ledger: &Ledger,
    input: WireInput<'_>,
    window: wire_file::Window<'_>,
    profile: Profile<'_>,
    evidence: &mut impl FnMut(u64) -> Option<Evidence>,
) -> Result<wire_file::Receipt, SyncError> {
    if !valid_identifier(profile.session) {
        return Err(SyncError::Input(io::ErrorKind::InvalidInput.into()));
    }
    pipeline::read_and_commit(ledger, input, window, |offset, bytes| {
        std::str::from_utf8(bytes)
            .ok()
            .and_then(|line| decode(line, profile, |_| evidence(offset)))
            .ok_or_else(|| {
                SyncError::Input(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unproven_kimi_loop_record",
                ))
                .at_line(offset)
            })
    })
}
