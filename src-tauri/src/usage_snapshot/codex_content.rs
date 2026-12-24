//! A Codex AgentMessage reports its own content-token count and start/end
//! instants. The interval excludes separate reasoning and tool items. Never
//! divide full response usage by it or infer duration from adjacent log rows.
//!
//! The message has no response ID. A matching thread and turn must have a
//! single verified model across all files. Only a turn with a sole metered
//! response is eligible for detail. Timing/order checks can only veto data.
//! Only opaque IDs, counts and times survive parsing. Body text is ignored.
use super::{
    BTreeMap, Group, Key, Object, Payload, Presence, Stamp, Tool, Values, codex_context, day,
    event_time, identity_digest, valid_identifier,
};
use serde::{Deserialize, Serialize};

const MIN_STREAM_MS: i64 = 1_000;
// Conservative association window, not part of the measured duration.
const MAX_FINALIZATION_MS: i64 = 250;

#[derive(Deserialize)]
struct Row<T> {
    timestamp: Stamp,
    payload: Object<T>,
}

#[derive(Deserialize)]
struct Completion {
    thread_id: String,
    turn_id: String,
    started_at_ms: i64,
    completed_at_ms: i64,
    content_token_count: u64,
    item: Object<Item>,
    #[serde(default)]
    response_id: Presence,
    #[serde(default)]
    session_id: Presence,
}

#[derive(Deserialize)]
struct Item {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    phase: Phase,
    #[serde(default)]
    response_id: Presence,
}

#[derive(Deserialize)]
struct Message {
    id: String,
    role: String,
    status: String,
    phase: Phase,
    #[serde(default)]
    response_id: Presence,
    #[serde(default)]
    thread_id: Presence,
    #[serde(default)]
    turn_id: Presence,
    #[serde(default)]
    session_id: Presence,
}

#[derive(Deserialize, Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Commentary,
    FinalAnswer,
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Sample {
    item: Key,
    tokens: u64,
    elapsed: u64,
    end: i64,
}

impl Sample {
    pub(super) fn checked(self, fields: Values) -> Option<(u64, u64)> {
        // The comparable part of output excludes reasoning. It can still
        // include formatting overhead and must not replace the content count.
        let non_reasoning = fields[2]?.checked_sub(fields[3]?)?;
        (self.tokens <= non_reasoning).then_some((self.tokens, self.elapsed))
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Pending {
    sample: Sample,
    thread: Key,
    turn: Key,
    phase: Phase,
    last_at: i64,
    confirmed: bool,
}

fn key(id: &str) -> Option<Key> {
    valid_identifier(id).then(|| identity_digest(Tool::Codex, &[id]))
}

impl Pending {
    fn in_window(self, at: i64) -> bool {
        self.last_at <= at && at <= self.sample.end + MAX_FINALIZATION_MS
    }

    pub(super) fn attach(self, p: &Payload, turn: Key, at: i64) -> Option<Sample> {
        // The normal meter parser has already checked the file's session
        // and rejected any inherited receipt or unowned child transaction.
        (self.confirmed
            && self.in_window(at)
            && day(self.sample.end) == day(at)
            && key(p.thread_id.as_deref()?)? == self.thread
            && valid_identifier(p.session_id.as_deref()?)
            && self.turn == turn)
            .then_some(self.sample)
    }
}

// One entry per trusted thread/turn, built after archive deduplication and
// receipt reconciliation. Compare original model digests, not display names.
#[derive(Default)]
pub(super) struct Turns(BTreeMap<(Key, Key), Turn>);

struct Turn {
    model: Option<Key>,
    single: bool,
}

impl Turns {
    pub(super) fn observe(&mut self, group: &Group) {
        let Some(key) = group.session.zip(group.turn) else {
            return;
        };
        if group.primary == 0 {
            return;
        }
        let model = group.model.filter(|_| {
            !group.conflict
                && !group.ambiguous_day
                && !group.ambiguous_instant
                && group.date.is_some()
                && group.at_ms.is_some()
                && group
                    .model_name
                    .as_ref()
                    .is_some_and(|name| !name.ends_with("-family"))
        });
        self.0
            .entry(key)
            .and_modify(|turn| {
                turn.single = false;
                if turn.model != model {
                    turn.model = None;
                }
            })
            .or_insert(Turn {
                model,
                single: true,
            });
    }

    pub(super) fn single_response(&self, group: &Group) -> Option<bool> {
        let turn = self.0.get(&(group.session?, group.turn?))?;
        (turn.model? == group.model?).then_some(turn.single)
    }
}

/// Every row consumes the previous proof, successful or otherwise. No
/// state can skip a tool, another message, an unreadable line or file EOF.
pub(super) fn advance(
    previous: Option<Pending>,
    envelope: &str,
    kind: Option<&str>,
    line: &[u8],
    thread: Option<Key>,
) -> Option<Pending> {
    match (envelope, kind) {
        ("event_msg", Some("item_completed")) => {
            let Object(row) = serde_json::from_slice::<Object<Row<Completion>>>(line).ok()?;
            let Object(c) = row.payload;
            let Object(item) = c.item;
            let end = c.completed_at_ms;
            let at = event_time(Tool::Codex, Some(row.timestamp))?;
            if item.kind != "AgentMessage"
                || c.response_id.0
                || c.session_id.0
                || item.response_id.0
                || !matches!(c.started_at_ms, 946_684_800_000..4_102_444_800_000)
                || end > at
                || end < c.started_at_ms + MIN_STREAM_MS
                || at - end > MAX_FINALIZATION_MS
                || c.content_token_count == 0
                || key(&c.thread_id)? != thread?
                || !codex_context(line)
            {
                return None;
            }
            Some(Pending {
                sample: Sample {
                    item: key(&item.id)?,
                    tokens: c.content_token_count,
                    elapsed: (end - c.started_at_ms) as u64,
                    end,
                },
                thread: thread?,
                turn: key(&c.turn_id)?,
                phase: item.phase,
                last_at: at,
                confirmed: false,
            })
        }
        ("response_item", Some("message")) => {
            let mut pending = previous?;
            let Object(row) = serde_json::from_slice::<Object<Row<Message>>>(line).ok()?;
            let Object(m) = row.payload;
            let at = event_time(Tool::Codex, Some(row.timestamp))?;
            if pending.confirmed
                || !pending.in_window(at)
                || m.role != "assistant"
                || m.status != "completed"
                || m.response_id.0
                || m.thread_id.0
                || m.turn_id.0
                || m.session_id.0
                || m.phase != pending.phase
                || key(&m.id)? != pending.sample.item
                || !codex_context(line)
            {
                return None;
            }
            pending.last_at = at;
            pending.confirmed = true;
            Some(pending)
        }
        _ => None,
    }
}

// Message → response must also be unique across archived files and replays.
// Conflicts affect this optional statistic only, never the meter itself.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Links {
    #[serde(with = "crate::usage_snapshot::keyed")]
    items: BTreeMap<Key, Option<Key>>,
    unkeyed: std::collections::BTreeSet<(Key, Key)>,
}

impl Links {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) fn cache_weight(&self) -> usize {
        self.items.len() + self.unkeyed.len()
    }

    fn insert(&mut self, item: Key, response: Option<Key>) {
        self.items
            .entry(item)
            .and_modify(|prior| {
                if *prior != response {
                    *prior = None;
                }
            })
            .or_insert(response);
    }

    pub(super) fn bind(&mut self, sample: Sample, response: Key) {
        self.insert(sample.item, Some(response));
    }

    pub(super) fn unkeyed(&mut self, session: Option<Key>, turn: Option<Key>) {
        if let Some(key) = session.zip(turn) {
            self.unkeyed.insert(key);
        }
    }

    pub(super) fn complete(&self, session: Option<Key>, turn: Option<Key>) -> bool {
        session
            .zip(turn)
            .is_some_and(|key| !self.unkeyed.contains(&key))
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.unkeyed.extend(other.unkeyed);
        for (item, response) in other.items {
            self.insert(item, response);
        }
    }

    pub(super) fn unique(&self, sample: Sample, response: Key) -> bool {
        self.items.get(&sample.item) == Some(&Some(response))
    }
}
