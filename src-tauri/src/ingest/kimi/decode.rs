//! Supported synthetic wire shapes; not evidence of any released client version.

use std::{collections::BTreeSet, fmt, marker::PhantomData};

use chrono::DateTime;
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};

use super::{
    Binding, Fact, Identity, Kind, MAX_MEMBERS_PER_TURN, Measurement, SyncError, valid_identifier,
    valid_identity,
};
use crate::pricing::Tokens;

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "type")]
    kind: String,
    usage: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct LoopRecord {
    event: Object<LoopEvent>,
}

#[derive(Deserialize)]
struct LoopEvent {
    usage: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Envelope {
    timestamp: Option<Scalar>,
    payload: Option<Object<Payload>>,
}

#[derive(Deserialize)]
struct PayloadOnly<T> {
    payload: Option<Object<T>>,
}

#[derive(Deserialize)]
struct AliasPayload {
    model: Option<Scalar>,
}

#[derive(Deserialize)]
struct ClosurePayload {}

#[derive(Deserialize)]
struct Payload {
    usage: Option<Object<Usage>>,
    model: Option<Scalar>,
    #[serde(rename = "llmStreamDurationMs")]
    generation_ms: Option<Scalar>,
}

#[derive(Deserialize)]
struct Usage {
    new_input_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl Usage {
    fn into_tokens(self) -> Option<Tokens> {
        let buckets = [
            self.new_input_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
            self.output_tokens,
        ];
        buckets.iter().any(Option::is_some).then_some(Tokens {
            new_input: self.new_input_tokens,
            cache_read: self.cache_read_tokens,
            cache_write: self.cache_write_tokens,
            output: self.output_tokens,
            total_input: None,
        })
    }
}

// A derived struct can also accept positional arrays; wire records are objects.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a wire object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

pub(super) enum Scalar {
    Text(String),
    Unsigned(u64),
    Other,
}

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ScalarVisitor;

        impl<'de> Visitor<'de> for ScalarVisitor {
            type Value = Scalar;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a wire field")
            }

            fn visit_str<E>(self, value: &str) -> Result<Scalar, E> {
                Ok(Scalar::Text(value.into()))
            }

            fn visit_bool<E>(self, _: bool) -> Result<Scalar, E> {
                Ok(Scalar::Other)
            }

            fn visit_u64<E>(self, value: u64) -> Result<Scalar, E> {
                Ok(Scalar::Unsigned(value))
            }

            fn visit_i64<E>(self, _: i64) -> Result<Scalar, E> {
                Ok(Scalar::Other)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Scalar, E> {
                Ok(Scalar::Other)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Scalar, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Scalar::Other)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Scalar, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Scalar::Other)
            }
        }

        deserializer.deserialize_any(ScalarVisitor)
    }
}

pub(super) fn decode(
    offset: u64,
    bytes: &[u8],
    binding: &mut impl FnMut(u64, Kind) -> Option<Binding>,
) -> Result<Fact, SyncError> {
    // serde's ignored-field path need not validate UTF-8 inside skipped strings.
    let Ok(line) = std::str::from_utf8(bytes) else {
        return Ok(deferred("invalid_wire_record", None));
    };
    let Ok(Object(header)) = serde_json::from_str::<Object<Header>>(line) else {
        return Ok(deferred("invalid_wire_record", None));
    };
    // These envelopes cannot be acknowledged as ignorable or interpreted as flat steps.
    if header.usage.is_some()
        || (header.kind == "context.append_loop_event"
            && serde_json::from_str::<LoopRecord>(line).is_ok_and(|r| r.event.0.usage.is_some()))
    {
        return Err(SyncError::Input(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unmapped_kimi_meter",
        ))
        .at_line(offset));
    }
    Ok(decode_flat(offset, &header.kind, line, binding))
}

fn decode_flat(
    offset: u64,
    kind: &str,
    line: &str,
    binding: &mut impl FnMut(u64, Kind) -> Option<Binding>,
) -> Fact {
    let kind = match kind {
        "turn" => Kind::Turn,
        "step.end" => Kind::StepEnd,
        "usage.record" => return decode_alias(offset, line, binding),
        "turn.end" => return decode_closure(offset, line, binding),
        "turn.start" | "step.start" => return Fact::Ignore,
        _ => {
            return if serde_json::from_str::<PayloadOnly<Payload>>(line)
                .ok()
                .and_then(|envelope| envelope.payload)
                .and_then(|Object(payload)| payload.usage)
                .and_then(|Object(usage)| usage.into_tokens())
                .is_some()
            {
                deferred("unsupported_metered_record", None)
            } else {
                Fact::Ignore
            };
        }
    };
    let Ok(envelope) = serde_json::from_str::<Envelope>(line) else {
        return deferred("invalid_wire_record", None);
    };
    let Some(Object(payload)) = envelope.payload else {
        return deferred("missing_known_tokens", None);
    };
    let Some(tokens) = payload.usage.and_then(|Object(usage)| usage.into_tokens()) else {
        return deferred("missing_known_tokens", None);
    };
    if tokens.known_total().is_err() {
        return deferred("invalid_terminal_usage", None);
    }
    let usage = Measurement {
        tokens,
        occurred_at_ms: match envelope.timestamp {
            Some(Scalar::Text(value)) => DateTime::parse_from_rfc3339(&value)
                .ok()
                .map(|time| time.timestamp_millis()),
            _ => None,
        },
        model: model_label(payload.model),
        generation_ms: match payload.generation_ms {
            Some(Scalar::Unsigned(value)) => Some(value),
            _ => None,
        },
        ttft_ms: None,
    };
    let bound = binding(offset, kind);
    match kind {
        Kind::Turn => {
            if let Some(Binding::Fallback(turn)) = bound
                && valid_identity(&turn)
            {
                return Fact::Fallback { turn, usage };
            }
        }
        Kind::StepEnd => {
            if let Some((turn, step)) = step_binding(bound) {
                return Fact::Step { turn, step, usage };
            }
        }
        _ => {}
    }
    deferred("missing_or_invalid_binding", Some(usage))
}

fn decode_alias(
    offset: u64,
    line: &str,
    binding: &mut impl FnMut(u64, Kind) -> Option<Binding>,
) -> Fact {
    // The usage carried by a usage.record is not this step's measurement.
    let Ok(envelope) = serde_json::from_str::<PayloadOnly<AliasPayload>>(line) else {
        return deferred("invalid_wire_record", None);
    };
    let Some(model) = envelope
        .payload
        .and_then(|Object(payload)| model_label(payload.model))
    else {
        return deferred("missing_or_invalid_model", None);
    };
    match step_binding(binding(offset, Kind::UsageRecord)) {
        Some((turn, step)) => Fact::Alias { turn, step, model },
        None => deferred("missing_or_invalid_binding", None),
    }
}

fn decode_closure(
    offset: u64,
    line: &str,
    binding: &mut impl FnMut(u64, Kind) -> Option<Binding>,
) -> Fact {
    let Ok(PayloadOnly::<ClosurePayload> { payload: Some(_) }) = serde_json::from_str(line) else {
        return deferred("invalid_wire_record", None);
    };
    match binding(offset, Kind::TurnEnd) {
        Some(Binding::Complete { turn, steps }) if valid_closure(&turn, &steps) => {
            Fact::Closed { turn, steps }
        }
        None => Fact::Ignore,
        _ => deferred("invalid_closure", None),
    }
}

fn step_binding(bound: Option<Binding>) -> Option<(Option<Identity>, Identity)> {
    match bound? {
        Binding::Independent(step) if valid_identity(&step) => Some((None, step)),
        Binding::Member { turn, step } if valid_member(&turn, &step) => Some((Some(turn), step)),
        _ => None,
    }
}

fn valid_member(turn: &Identity, step: &Identity) -> bool {
    valid_identity(turn)
        && valid_identity(step)
        && turn.session == step.session
        && turn.key != step.key
        && !(turn.agent.is_some()
            && turn.agent == step.agent
            && turn
                .parent_agent
                .as_ref()
                .zip(step.parent_agent.as_ref())
                .is_some_and(|(owner_parent, step_parent)| owner_parent != step_parent))
}

fn valid_closure(turn: &Identity, steps: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    valid_identity(turn)
        && !steps.is_empty()
        && steps.len() <= MAX_MEMBERS_PER_TURN
        && steps
            .iter()
            .all(|step| step != &turn.key && valid_identifier(step) && seen.insert(step.as_str()))
}

pub(super) fn model_label(value: Option<Scalar>) -> Option<String> {
    match value {
        Some(Scalar::Text(label)) if label.is_ascii() && valid_identifier(&label) => Some(label),
        _ => None,
    }
}

fn deferred(reason: &'static str, usage: Option<Measurement>) -> Fact {
    Fact::Deferred {
        reason: reason.into(),
        usage,
    }
}
