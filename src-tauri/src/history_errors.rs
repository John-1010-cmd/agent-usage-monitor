//! Anonymous, terminal failure observations for a single foreground scan.
//! A failed attempt is not a usage meter. Neither free text nor identifiers
//! leave this module. Only errors committed with a trusted file can be shown.
use crate::{
    json_object::Object,
    kimi::valid_identifier,
    monitor::{Tool, identity_digest},
    usage_breakdown::model_label,
};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type Id = [u8; 32];

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Quota,
    RateLimit,
    Cancelled,
    Other,
}

#[derive(Debug, Eq, PartialEq, Serialize, Clone, Deserialize)]
pub struct ErrorBucket {
    pub date: Option<String>,
    pub model: Option<String>,
    pub kind: Category,
    pub records: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Incident {
    date: Option<NaiveDate>,
    model: Option<String>,
    kind: Category,
    owner: Option<Id>,
}

#[derive(Clone, Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Failures {
    #[serde(with = "crate::usage_snapshot::keyed")]
    entries: BTreeMap<Id, Option<Incident>>,
    step_turns: BTreeSet<Id>,
}

fn date(ms: i64) -> Option<NaiveDate> {
    if !(946_684_800_000..4_102_444_800_000).contains(&ms) {
        return None;
    }
    Some((DateTime::<Utc>::from_timestamp_millis(ms)? + TimeDelta::hours(8)).date_naive())
}

fn day(text: &str) -> Option<NaiveDate> {
    date(DateTime::parse_from_rfc3339(text).ok()?.timestamp_millis())
}

fn cancelled(value: &str) -> bool {
    matches!(
        value,
        "cancelled" | "canceled" | "user_cancelled" | "interrupted" | "aborted"
    )
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Code {
    Text(String),
    Number(u16),
}

#[derive(Deserialize)]
struct Details {
    #[serde(alias = "statusCode")]
    status_code: Option<u16>,
}

#[derive(Deserialize)]
struct Reason {
    code: Option<Code>,
    codex_error_info: Option<String>,
    #[serde(alias = "statusCode", alias = "http_status")]
    status_code: Option<u16>,
    details: Option<Object<Details>>,
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Failure {
    Structured(Object<Reason>),
    Text(String),
}

impl Failure {
    // Only inspect the error field of a known terminal event. In particular
    // an ordinary message mentioning "429" can never create an incident.
    fn category(&self) -> Category {
        let (code, http, message) = match self {
            Self::Text(text) => ("", None, text.as_str()),
            Self::Structured(Object(reason)) => {
                let code = reason.codex_error_info.as_deref().or(match &reason.code {
                    Some(Code::Text(s)) => Some(s.as_str()),
                    _ => None,
                });
                let http = reason.status_code.or(match reason.code {
                    Some(Code::Number(n)) => Some(n),
                    _ => reason.details.as_ref().and_then(|d| d.0.status_code),
                });
                (
                    code.unwrap_or(""),
                    http,
                    reason.message.as_deref().unwrap_or(""),
                )
            }
        };
        let code = code.to_ascii_lowercase();
        let message = message.to_ascii_lowercase();
        if matches!(
            code.as_str(),
            "usage_limit_exceeded" | "insufficient_quota" | "quota_exceeded" | "quota_exhausted"
        ) || [
            "quota reached",
            "quota exceeded",
            "quota exhausted",
            "insufficient_quota",
            "usage limit reached",
        ]
        .iter()
        .any(|s| message.contains(s))
        {
            Category::Quota
        } else if http == Some(429)
            || matches!(
                code.as_str(),
                "429" | "rate_limit_exceeded" | "too_many_requests" | "rate_limited"
            )
            || [
                "http 429",
                "429 too many requests",
                "rate_limit_exceeded",
                "rate limit exceeded",
            ]
            .iter()
            .any(|s| message.contains(s))
        {
            Category::RateLimit
        } else if cancelled(&code)
            || message.contains("context canceled")
            || message.contains("context cancelled")
        {
            Category::Cancelled
        } else {
            Category::Other
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    agent_id: Option<String>,
    session_id: Option<String>,
    turn_id: String,
    uuid: String,
    model: Option<String>,
    finish_reason: String,
    error: Option<Failure>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Turn {
    Text(String),
    Number(u64),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    agent_id: String,
    session_id: Option<String>,
    time: Option<i64>,
    event: Option<Object<Step>>,
    turn_id: Option<Turn>,
    reason: Option<String>,
    error: Option<Failure>,
}

#[derive(Deserialize)]
struct Rollout {
    timestamp: Option<String>,
    #[serde(alias = "threadId")]
    thread_id: Option<String>,
    #[serde(alias = "sessionId")]
    session_id: Option<String>,
    payload: Object<Terminal>,
}

#[derive(Deserialize)]
struct Terminal {
    #[serde(rename = "type")]
    kind: String,
    turn_id: String,
    #[serde(alias = "threadId")]
    thread_id: Option<String>,
    #[serde(alias = "sessionId")]
    session_id: Option<String>,
    reason: Option<String>,
    model: Option<String>,
    error: Option<Failure>,
}

#[cfg(unix)]
#[derive(Deserialize)]
struct Planner {
    step_index: u64,
    created_at: Option<String>,
    model: Option<String>,
    error: Option<Failure>,
}

impl Failures {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn cache_weight(&self) -> usize {
        self.entries.len() + self.step_turns.len()
    }

    fn insert(&mut self, key: Id, incident: Option<Incident>) {
        self.entries
            .entry(key)
            .and_modify(|old| {
                if *old != incident {
                    *old = None;
                }
            })
            .or_insert(incident);
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.step_turns.extend(other.step_turns);
        for (key, incident) in other.entries {
            self.insert(key, incident);
        }
    }

    pub(crate) fn rows(self) -> Vec<ErrorBucket> {
        let mut counts = BTreeMap::<_, u32>::new();
        for (key, event) in self.entries {
            // The turn is a fallback for provider failures without a failed
            // step. A turn notification must not duplicate the step itself.
            if !self.step_turns.contains(&key)
                && let Some(event) = event
            {
                let count = counts
                    .entry((event.date, event.model, event.kind))
                    .or_default();
                *count = count.saturating_add(1);
            }
        }
        counts
            .into_iter()
            .map(|((date, model, kind), records)| ErrorBucket {
                date: date.map(|d| d.to_string()),
                model,
                kind,
                records,
            })
            .collect()
    }

    /// Caller has already verified event type, parent declarations and path.
    pub(crate) fn kimi(&mut self, line: &[u8], agent: Id, is_step: bool) {
        let Ok(Object(wire)) = serde_json::from_slice::<Object<Wire>>(line) else {
            return;
        };
        let a = &wire.agent_id;
        if !valid_identifier(a) || identity_digest(Tool::Kimi, &[a]) != agent {
            return;
        }
        let mut session = wire.session_id.as_deref().filter(|s| !s.is_empty());
        let (key, kind, model, turn_key) = if is_step {
            let Some(Object(step)) = wire.event.as_ref() else {
                return;
            };
            if !valid_identifier(&step.turn_id)
                || !valid_identifier(&step.uuid)
                || step.agent_id.as_ref().is_some_and(|v| v != a)
            {
                return;
            }
            if let Some(id) = step.session_id.as_deref().filter(|s| !s.is_empty()) {
                if session.is_some_and(|s| s != id) {
                    return;
                }
                session = Some(id);
            }
            let kind = match step.finish_reason.as_str() {
                "error" | "failed" => step
                    .error
                    .as_ref()
                    .map_or(Category::Other, Failure::category),
                reason if cancelled(reason) => Category::Cancelled,
                _ => return,
            };
            let turn = identity_digest(Tool::Kimi, &[a, &step.turn_id]);
            (
                identity_digest(Tool::Kimi, &[a, &step.turn_id, &step.uuid]),
                kind,
                step.model.as_deref(),
                Some(turn),
            )
        } else {
            let turn = match wire.turn_id {
                Some(Turn::Text(text)) if valid_identifier(&text) => text,
                Some(Turn::Number(n)) => n.to_string(),
                _ => return,
            };
            let Some(error @ Failure::Structured(Object(reason))) = wire.error.as_ref() else {
                return;
            };
            if wire.reason.as_deref() != Some("failed")
                || wire.event.is_some()
                || !reason
                    .status_code
                    .or_else(|| reason.details.as_ref()?.0.status_code)
                    .is_some_and(|code| (400..600).contains(&code))
            {
                return;
            }
            (
                identity_digest(Tool::Kimi, &[a, &turn]),
                error.category(),
                None,
                None,
            )
        };
        if session.is_some_and(|s| !valid_identifier(s)) {
            return;
        }
        if let Some(turn) = turn_key {
            self.step_turns.insert(turn);
        }
        self.insert(
            key,
            Some(Incident {
                date: wire.time.and_then(date),
                model: model.and_then(model_label),
                kind,
                owner: session.map(|s| identity_digest(Tool::Kimi, &[s])),
            }),
        );
    }

    pub(crate) fn bind_kimi(&mut self, session: Option<Id>) {
        self.entries.retain(|_, event| {
            if let Some(event) = event {
                if event.owner.is_some() && event.owner != session {
                    return false;
                }
                event.owner = session;
            }
            true
        });
    }

    pub(crate) fn codex(&mut self, line: &[u8], thread: Id, session: Id, main: bool) {
        let Ok(Object(row)) = serde_json::from_slice::<Object<Rollout>>(line) else {
            return;
        };
        let Object(p) = row.payload;
        let valid = |s: &str, id| valid_identifier(s) && identity_digest(Tool::Codex, &[s]) == id;
        if !valid_identifier(&p.turn_id)
            || (!main && (p.thread_id.is_none() || p.session_id.is_none()))
            || [row.thread_id, p.thread_id]
                .iter()
                .flatten()
                .any(|s| !valid(s, thread))
            || [row.session_id, p.session_id]
                .iter()
                .flatten()
                .any(|s| !valid(s, session))
        {
            return;
        }
        let kind = match (p.kind.as_str(), p.error.as_ref()) {
            ("turn_aborted", _) if p.reason.as_deref().is_some_and(cancelled) => {
                Category::Cancelled
            }
            ("task_complete", Some(error @ Failure::Structured(Object(reason))))
                if reason.codex_error_info.as_deref().is_some_and(|s| {
                    !s.trim().is_empty() && !s.contains("tool") && !s.contains("command")
                }) || reason.status_code.is_some_and(|n| (400..600).contains(&n))
                    || error.category() != Category::Other =>
            {
                error.category()
            }
            _ => return,
        };
        self.insert(
            identity_digest(Tool::Codex, &[&p.turn_id]),
            Some(Incident {
                date: row.timestamp.as_deref().and_then(day),
                model: p.model.as_deref().and_then(model_label),
                kind,
                owner: Some(thread),
            }),
        );
    }

    #[cfg(unix)]
    pub(crate) fn planner(&mut self, line: &[u8], tool: Tool, conversation: &str, status: &str) {
        let Ok(Object(row)) = serde_json::from_slice::<Object<Planner>>(line) else {
            return;
        };
        let kind = match status.to_ascii_lowercase().as_str() {
            "error" | "failed" => row
                .error
                .as_ref()
                .map_or(Category::Other, Failure::category),
            reason if cancelled(reason) => Category::Cancelled,
            _ => return,
        };
        self.insert(
            identity_digest(tool, &[conversation, &row.step_index.to_string()]),
            Some(Incident {
                date: row.created_at.as_deref().and_then(day),
                model: row
                    .model
                    .as_deref()
                    .and_then(|name| crate::antigravity_history::planner_model_label(tool, name)),
                kind,
                owner: None,
            }),
        );
    }
}
