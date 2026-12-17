//! Replay for explicitly supplied JSONL and trusted, out-of-band evidence. No client discovery.
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::pricing::Tokens;

mod input;
pub use crate::kimi::{Progress, SyncError};
pub use input::replay_file;
pub(crate) use input::sync_batch;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Stage {
    Partial,
    Terminal,
}

/// A stamp from the caller's evidence, not a timestamp or the order of arrival.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Stamp {
    pub stage: Stage,
    pub revision: u64,
}

/// Association labels identify a single proven link across streams; request ID alone is not proof.
pub enum Evidence {
    Snapshot {
        stamp: Stamp,
        association: Option<String>,
    },
    Proof {
        association: String,
    },
}

#[derive(Clone, Copy)]
pub struct Input<'a> {
    pub root: &'a Path,
    pub relative_jsonl: &'a Path,
    pub stream: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub stamp: Stamp,
    pub tokens: Tokens,
    pub model: Option<String>,
    pub occurred_at_ms: Option<i64>,
}

pub(crate) enum Fact {
    Ignore,
    Snapshot {
        message_id: String,
        data: Snapshot,
    },
    Fragment {
        association: String,
        request_id: String,
        data: Snapshot,
    },
    Proof {
        association: String,
        request_id: String,
        message_id: String,
    },
}
