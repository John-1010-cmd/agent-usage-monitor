use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::pricing::Tokens;

mod decode;
pub mod nested;
mod pipeline;
pub(crate) mod wire_file;

pub(crate) use pipeline::sync_batch;
pub use pipeline::{SyncError, sync_file};

pub(crate) const MAX_MEMBERS_PER_TURN: usize = 1024;

pub(crate) fn valid_identifier(value: &str) -> bool {
    value.len() <= 256
        && value.chars().any(char::is_alphanumeric)
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
}

pub(crate) fn valid_identity(id: &Identity) -> bool {
    valid_identifier(&id.key)
        && valid_identifier(&id.session)
        && id.agent.as_deref().is_none_or(valid_identifier)
        && id.parent_agent.as_deref().is_none_or(valid_identifier)
        && !matches!((&id.agent, &id.parent_agent), (Some(agent), Some(parent)) if agent == parent)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Detail {
    pub agent: Option<String>,
    pub parent_agent: Option<String>,
    pub generation_ms: Option<u64>,
    pub ttft_ms: Option<u64>,
}

/// An evidence-backed, source-wide logical key; not a file path or line number.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub key: String,
    pub session: String,
    pub agent: Option<String>,
    pub parent_agent: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Turn,
    StepEnd,
    UsageRecord,
    TurnEnd,
}

/// Supplied only for an already-read record. `Complete` attests the exact, disjoint scope,
/// not just that the file or turn ended. No client version is enabled by this interface.
pub enum Binding {
    Fallback(Identity),
    Member { turn: Identity, step: Identity },
    Independent(Identity),
    Complete { turn: Identity, steps: Vec<String> },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Measurement {
    pub tokens: Tokens,
    pub occurred_at_ms: Option<i64>,
    pub model: Option<String>,
    pub generation_ms: Option<u64>,
    pub ttft_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum Fact {
    Ignore,
    Deferred {
        reason: String,
        usage: Option<Measurement>,
    },
    Fallback {
        turn: Identity,
        usage: Measurement,
    },
    Step {
        turn: Option<Identity>,
        step: Identity,
        usage: Measurement,
    },
    Alias {
        turn: Option<Identity>,
        step: Identity,
        model: String,
    },
    Closed {
        turn: Identity,
        steps: Vec<String>,
    },
}

/// File identity plus byte anchors for the last committed prefix; never stores file content.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Checkpoint {
    pub offset: u64,
    pub stamp: String,
}

pub(crate) struct WireLine {
    pub offset: u64,
    pub bytes: Option<Vec<u8>>,
    pub prefix_digest: [u8; 32],
}

pub(crate) struct WireBatch {
    pub horizon: u64,
    pub next: Checkpoint,
    pub lines: Vec<WireLine>,
    pub tail_stamp: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Progress {
    pub from: u64,
    pub through: u64,
    pub complete_lines: usize,
    pub partial_tail: bool,
}

/// A single explicitly selected `wire.jsonl` under an approved sessions root.
/// `stream` is an opaque local checkpoint key, not a pricing or event identity.
#[derive(Clone, Copy)]
pub struct WireInput<'a> {
    pub sessions_root: &'a Path,
    pub relative_wire: &'a Path,
    pub stream: &'a str,
}
