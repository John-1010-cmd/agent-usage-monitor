//! Read-only dashboard history and separate local sync times. No access to source logs.
use serde::{Deserialize, Serialize};

mod sample;
pub use sample::sample_ledger;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Local,
    Sample,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    All,
    Kimi,
    Codex,
    #[serde(rename = "antigravity_app")]
    AntigravityApp,
    #[serde(rename = "antigravity_ide")]
    AntigravityIde,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    pub mode: Mode,
    pub source: Source,
    pub watermark: String,
    pub revision: String,
    pub digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub mode: Mode,
    pub source: Source,
    pub page: u32,
    pub snapshot: Option<Snapshot>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub records: u32,
    pub known_tokens: String,
    pub incomplete_token_records: u32,
    pub known_cost_usd: Option<String>,
    pub priced_records: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    pub id: String,
    pub source: Source,
    pub occurred_at_ms: String,
    pub session_mark: Option<String>,
    pub raw_model: Option<String>,
    pub known_tokens: String,
    pub tokens_complete: bool,
    pub new_input: Option<String>,
    pub cache_read: Option<String>,
    pub cache_write: Option<String>,
    pub output: Option<String>,
    pub cost_usd: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub snapshot: Snapshot,
    pub page: u32,
    pub page_count: u32,
    pub summary: Summary,
    pub rows: Vec<Detail>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Reply {
    NotInitialized { mode: Mode },
    Ready { mode: Mode, data: Page },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LastSuccessMs {
    pub kimi: Option<String>,
    pub codex: Option<String>,
    pub claude: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub antigravity_app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub antigravity_ide: Option<String>,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SyncStatus {
    NotInitialized,
    Ready { last_success_ms: LastSuccessMs },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadError {
    InvalidRequest,
    SnapshotExpired,
    LedgerUnavailable,
    IncompatibleSchema,
}

pub const PAGE_SIZE: u32 = 20;
