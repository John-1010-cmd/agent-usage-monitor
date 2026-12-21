//! Wire contract for the dashboard. Counts over 32 bits and money cross IPC as decimal strings.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) fn displayable_model(label: &str) -> bool {
    label.len() <= 96
        && label
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && label.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'@' | b'+' | b'-')
        })
}

pub(crate) fn identity_digest(source: Tool, fields: &[&str]) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update([source as u8]);
    for field in fields {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field.as_bytes());
    }
    digest.finalize().into()
}

pub(crate) fn mark(source: Tool, fields: &[&str]) -> String {
    let digest = identity_digest(source, fields);
    let prefix = u64::from_be_bytes(digest[..8].try_into().unwrap());
    format!("{prefix:016x}")
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tool {
    Kimi,
    Codex,
    Claude,
    #[serde(rename = "antigravity_app")]
    AntigravityApp,
    #[serde(rename = "antigravity_ide")]
    AntigravityIde,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Model {
    pub source: Tool,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Range {
    Today,
    Last24h,
    Days {
        days: u8,
    },
    /// Minute-precision local date/time or RFC 3339 with explicit offset. None ends at now.
    Custom {
        start: String,
        end: Option<String>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Scope {
    pub range: Range,
    pub zone: String,
    // Each tool currently corresponds to exactly one log source.
    pub source: Option<Tool>,
    pub model: Option<Model>,
}

impl Scope {
    pub fn ends_now(&self) -> bool {
        !matches!(self.range, Range::Custom { end: Some(_), .. })
    }
    pub fn matches(&self, source: Tool, name: Option<&str>) -> bool {
        self.source.is_none_or(|s| s == source)
            && self
                .model
                .as_ref()
                .is_none_or(|m| m.source == source && m.name.as_deref() == name)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tab {
    Usage,
    Sources,
    Models,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "query", rename_all = "camelCase", deny_unknown_fields)]
pub enum Query {
    Collection {},
    History(Box<HistoryRequest>),
    Live { scope: Scope },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    pub scope: Scope,
    pub as_of_ms: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub generation: String,
    pub revision: String,
    pub watermark: String,
    pub digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryRequest {
    pub scope: Scope,
    pub tab: Tab,
    pub page: u32,
    pub snapshot: Option<Snapshot>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HitRate {
    pub read: String,
    pub input: String,
    pub percent: Option<f64>,
    pub samples: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
    pub records: u32,
    pub known_tokens: Option<String>,
    pub incomplete_token_records: u32,
    pub new_input: Option<String>,
    pub output: Option<String>,
    pub cache_read: Option<String>,
    pub cache_write: Option<String>,
    pub hit: HitRate,
    pub known_cost_usd: Option<String>,
    pub priced_records: u32,
    pub average_tok_s: Option<f64>,
    pub speed_samples: u32,
    pub estimated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bucket {
    pub start_ms: i64,
    pub metrics: Metrics,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub source: Tool,
    pub raw_model: Option<String>,
    pub metrics: Metrics,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: String,
    pub source: Tool,
    pub occurred_at_ms: i64,
    pub session_mark: Option<String>,
    pub agent_mark: Option<String>,
    pub raw_model: Option<String>,
    pub known_tokens: Option<String>,
    pub tokens_complete: bool,
    pub new_input: Option<String>,
    pub output: Option<String>,
    pub cache_read: Option<String>,
    pub cache_write: Option<String>,
    pub cost_usd: Option<String>,
    pub generation_ms: Option<String>,
    pub ttft_ms: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub snapshot: Snapshot,
    pub tab: Tab,
    pub page: u32,
    pub page_count: u32,
    pub summary: Metrics,
    pub kimi_five_minutes: Option<HitRate>,
    pub hourly: bool,
    pub trend: Vec<Bucket>,
    pub sources: Vec<Tool>,
    pub models: Vec<Model>,
    pub rows: Vec<Row>,
    pub groups: Vec<Group>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    #[default]
    Idle,
    Scanning,
    Following,
    Partial,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Problem {
    NotFound,
    PermissionDenied,
    Unsupported,
    PartialLine,
    Changed,
    Storage,
    ReadFailed,
    Gap,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProgress {
    pub source: Tool,
    pub phase: Phase,
    pub problem: Option<Problem>,
    pub files: u32,
    pub finished: u32,
    pub lines: String,
    pub gaps: String,
    pub last_success_ms: Option<i64>,
}

impl SourceProgress {
    pub fn idle(source: Tool) -> Self {
        Self {
            source,
            phase: Phase::Idle,
            problem: None,
            files: 0,
            finished: 0,
            lines: "0".into(),
            gaps: "0".into(),
            last_success_ms: None,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "not_paused")]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prices: Option<Prices>,
    pub version: String,
    pub sources: Vec<SourceProgress>,
}

fn not_paused(paused: &bool) -> bool {
    !*paused
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Prices {
    Builtin,
    Local,
    Retained,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NoRate {
    Waiting,
    Unsupported,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Active {
    pub source: Tool,
    pub session_mark: String,
    pub agent_mark: String,
    pub response_mark: String,
    pub raw_model: Option<String>,
    pub source_ms: i64,
    pub observed_ms: i64,
    pub tok_s: Option<f64>,
    pub reason: Option<NoRate>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Completion {
    pub samples: u32,
    pub median_tok_s: f64,
    pub completed_ms: i64,
    pub observed_ms: i64,
    pub estimated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveView {
    pub as_of_ms: i64,
    pub active: Vec<Active>,
    pub recent: Option<Completion>,
}

/// Internal only: stable, independently attested response identity, never exposed to the page.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ResponseKey {
    pub source: Tool,
    pub session: String,
    pub agent: String,
    pub response: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignalKind {
    Active,
    NoCounter,
    Count(u64),
    End,
    Cancel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Signal {
    pub key: ResponseKey,
    pub model: Option<String>,
    pub source_ms: i64,
    pub observed_ms: i64,
    pub kind: SignalKind,
}
