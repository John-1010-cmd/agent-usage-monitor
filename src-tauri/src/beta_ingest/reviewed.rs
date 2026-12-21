//! File-local adapters for a version-reviewed, independently attested
//! generation. No direct I/O. The preview and subsequent sync call these
//! decoders on the bytes protected by the ordinary ledger/replay protocol.
use crate::{
    client_capabilities::HistoryProfile,
    codex::{self, Binding, PayloadEvidence, PayloadField},
    discovery::Candidate,
    json_object::Object,
    kimi::{self, Fact, SyncError, nested, valid_identifier},
    sync::{Failure, SelectedFile, Source},
};
use serde::{Deserialize, de::IgnoredAny};
use std::{io, path::Path};

pub(super) fn select(
    file: &Candidate,
    profile: HistoryProfile,
) -> Result<SelectedFile<'_>, Failure> {
    if file.area().source() != profile.source || !valid_identifier(&profile.session) {
        return Err(Failure::InvalidSelection);
    }
    let root = Path::new("/");
    let relative = file.reviewed_path();
    let stream = file.stream();
    let selected = match profile.source {
        Source::Kimi => {
            // The nested ledger has not released a child mapping. A child
            // file is not a main wire even if it repeats main's step IDs.
            if relative
                .parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                != Some("main")
            {
                return Err(Failure::Unsupported);
            }
            SelectedFile::reviewed_kimi(
                kimi::WireInput {
                    sessions_root: root,
                    relative_wire: relative,
                    stream,
                },
                move |line| kimi_fact(line, &profile),
            )
        }
        Source::Codex => SelectedFile::reviewed_codex(
            codex::Input {
                root,
                relative_jsonl: relative,
                stream,
            },
            profile.auxiliary_only,
            move |line, thread| {
                codex_binding(line, thread, &profile).ok_or_else(|| {
                    SyncError::Input(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unproven_codex_owner",
                    ))
                })
            },
        ),
        _ => return Err(Failure::Unsupported),
    };
    Ok(selected.discovered(file.horizon()))
}

// File-level permission cannot silently become permission to book inherited
// payloads. Agent notifications never attest model usage or a new parent.
#[derive(Deserialize)]
struct Origin {
    #[serde(alias = "parentAgentId")]
    parent_agent_id: Option<String>,
    #[serde(alias = "parentThreadId")]
    parent_thread_id: Option<IgnoredAny>,
    #[serde(alias = "parentSessionId")]
    parent_session_id: Option<IgnoredAny>,
    #[serde(alias = "forkedFromId")]
    forked_from_id: Option<IgnoredAny>,
    #[serde(alias = "subAgent", alias = "sub_agent")]
    subagent: Option<IgnoredAny>,
    #[serde(alias = "agentRole")]
    agent_role: Option<IgnoredAny>,
    #[serde(alias = "agentNickname")]
    agent_nickname: Option<IgnoredAny>,
    #[serde(alias = "agentId")]
    agent_id: Option<String>,
    #[serde(alias = "sessionId")]
    session_id: Option<String>,
}

impl Origin {
    fn matches(&self, profile: &HistoryProfile) -> bool {
        self.parent_agent_id.is_none()
            && self.parent_thread_id.is_none()
            && self.parent_session_id.is_none()
            && self.forked_from_id.is_none()
            && self.subagent.is_none()
            && self.agent_role.is_none()
            && self.agent_nickname.is_none()
            && self
                .agent_id
                .as_deref()
                .is_none_or(|a| profile.source == Source::Kimi && a == "main")
            && self
                .session_id
                .as_deref()
                .is_none_or(|s| s == profile.session)
    }
}

#[derive(Deserialize)]
struct Wire {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "subagentId")]
    child: Option<String>,
    usage: Option<Object<IgnoredAny>>,
    event: Option<Object<Event>>,
    payload: Option<Object<Event>>,
}
#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: Option<String>,
    usage: Option<IgnoredAny>,
}
#[derive(Deserialize)]
struct NestedOrigin {
    event: Object<Origin>,
}

fn kimi_fact(line: &str, profile: &HistoryProfile) -> Option<Fact> {
    let Object(wire) = serde_json::from_str::<Object<Wire>>(line).ok()?;
    let Object(mut owner) = serde_json::from_str::<Object<Origin>>(line).ok()?;
    if wire.payload.as_ref().is_some_and(|p| p.0.usage.is_some()) {
        return None;
    }
    if wire.kind == "subagent.spawned" {
        return (owner.parent_agent_id.take().as_deref() == Some("main")
            && owner.matches(profile)
            && wire
                .child
                .is_some_and(|c| valid_identifier(&c) && c != "main")
            && wire.event.is_none()
            && wire.usage.is_none())
        .then_some(Fact::Ignore);
    }
    if !owner.matches(profile) {
        return None;
    }
    if wire.kind == "usage.record" {
        // Unkeyed hints are never linked to the nearest step, even if
        // the model, time and every token bucket happen to match.
        return (profile.auxiliary_only && wire.usage.is_some() && wire.event.is_none())
            .then_some(Fact::Ignore);
    }
    if wire.kind == "context.append_loop_event"
        && let Some(Object(event)) = &wire.event
        && event.kind.as_deref() == Some("step.end")
    {
        let Object(origin) = serde_json::from_str::<Object<NestedOrigin>>(line).ok()?;
        if !origin.event.0.matches(profile)
            || owner.agent_id.as_deref() != Some("main")
            || wire.usage.is_some()
        {
            return None;
        }
        if event.usage.is_none() {
            return Some(Fact::Deferred {
                reason: "missing_step_usage".into(),
                usage: None,
            });
        }
    }
    let scope = nested::Profile {
        session: &profile.session,
        time: if profile.event_time_verified {
            nested::TimeUnit::UnixMilliseconds
        } else {
            nested::TimeUnit::Unknown
        },
        input_other_is_new: profile.input_verified,
        stream_is_generation: false,
    };
    nested::decode_with(line, scope, |request| {
        let nested::Request::Terminal { step, has_model } = request else {
            return None;
        };
        if !(profile.independent)(&profile.session, &step.key(&profile.session)) {
            return None;
        }
        Some(if has_model && profile.terminal_model_verified {
            nested::Evidence::IndependentWithModel(step.clone())
        } else {
            nested::Evidence::Independent(step.clone())
        })
    })
}

#[derive(Deserialize)]
struct Rollout {
    #[serde(rename = "type")]
    kind: String,
    response: Option<Object<Response>>,
    payload: Option<Object<Payload>>,
}
#[derive(Deserialize)]
struct PayloadOrigin {
    payload: Object<Origin>,
}
#[derive(Deserialize)]
struct Response {
    id: String,
}
#[derive(Deserialize)]
struct Payload {
    id: Option<String>,
    response_id: Option<String>,
    turn_id: Option<String>,
    model: Option<IgnoredAny>,
    usage: Option<Object<Meter>>,
    token_usage: Option<Object<Meter>>,
}

#[derive(Deserialize)]
struct Meter {
    input_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
    cached_input_tokens: Option<u64>,
    input_tokens_details: Option<Object<InputDetails>>,
    reasoning_output_tokens: Option<u64>,
    output_tokens_details: Option<Object<OutputDetails>>,
}
#[derive(Deserialize)]
struct InputDetails {
    cached_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct OutputDetails {
    reasoning_tokens: Option<u64>,
}

impl Meter {
    fn consistent(self) -> bool {
        let alias = |a: Option<u64>, b: Option<u64>, total: u64| {
            a.zip(b).is_none_or(|(a, b)| a == b) && a.or(b).is_some_and(|count| count <= total)
        };
        self.input_tokens.checked_add(self.output_tokens) == Some(self.total_tokens)
            && alias(
                self.cached_input_tokens,
                self.input_tokens_details.and_then(|d| d.0.cached_tokens),
                self.input_tokens,
            )
            && alias(
                self.reasoning_output_tokens,
                self.output_tokens_details
                    .and_then(|d| d.0.reasoning_tokens),
                self.output_tokens,
            )
    }
}

// Outer None rejects the line. Some(None) delegates an ordinary non-meter
// record to the standard decoder, preserving its header and ambiguity checks.
fn codex_binding(
    line: &str,
    thread: Option<&str>,
    profile: &HistoryProfile,
) -> Option<Option<Binding>> {
    let Object(row) = serde_json::from_str::<Object<Rollout>>(line).ok()?;
    if row.kind == "session_meta" {
        return (thread.is_none()
            && crate::usage_snapshot::codex_primary(line.as_bytes())
            && row.payload?.0.id.as_deref() == Some(&profile.session))
        .then_some(None);
    }
    let session = thread.filter(|s| *s == profile.session)?;
    let root_matches =
        || serde_json::from_str::<Object<Origin>>(line).is_ok_and(|o| o.0.matches(profile));
    if row.kind == "response.completed" {
        let id = row.response?.0.id;
        return (root_matches()
            && profile.input_verified
            && profile.event_time_verified
            && profile.terminal_model_verified
            && (profile.independent)(session, &id))
        .then_some(Some(Binding::Response));
    }
    let Some(Object(data)) = row.payload else {
        return Some(None);
    };
    let (field, meter) = match (data.usage, data.token_usage) {
        (Some(Object(m)), None) => (PayloadField::Usage, m),
        (None, Some(Object(m))) => (PayloadField::TokenUsage, m),
        (None, None) => return Some(None),
        _ => return None,
    };
    let response = data.response_id?;
    let Object(owner) = serde_json::from_str::<Object<PayloadOrigin>>(line).ok()?;
    if !root_matches()
        || !owner.payload.0.matches(profile)
        || !meter.consistent()
        || !valid_identifier(&response)
        || !(profile.independent)(session, &response)
        || (!profile.terminal_model_verified && data.model.is_some())
    {
        return None;
    }
    Some(Some(Binding::Payload(PayloadEvidence {
        field,
        thread: session.into(),
        response,
        turn: data.turn_id,
        input_is_total: profile.input_verified,
        timestamp_is_completion: profile.event_time_verified && field == PayloadField::Usage,
    })))
}
