//! Anonymous observations over either bounded samples or streamed history.
//! This module cannot discover paths, write a ledger or grant capabilities.

mod codex_content;
mod codex_response;
pub(crate) mod keyed;
mod model_links;
mod related;
use crate::{
    json_object::Object,
    kimi::valid_identifier,
    monitor::{Tool, identity_digest},
    sync::Source,
    usage_breakdown::{Breakdown, model_label},
};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use related::{Family, Node, Owner, Role, Scope};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::collections::BTreeMap;

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_LINES: usize = 512;
pub const MAX_LINE_BYTES: usize = 256 * 1024;
pub const MAX_FILES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    FileCount,
    Unsupported,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counter {
    pub n: u32,
    pub sum: Option<u128>,
}

impl Counter {
    pub(crate) fn add(&mut self, value: u64) {
        self.n = self.n.saturating_add(1);
        *self.sum.get_or_insert(0) += u128::from(value);
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Accepted files only. held_contexts is a subset of rejected_files.
    pub files: u32,
    pub rejected_files: u32,
    pub held_contexts: u32,
    pub lines: u32,
    pub invalid: u32,
    pub tail: u32,
    pub primary_rows: u32,
    /// A terminal step can be present without any usage (e.g. interrupted).
    #[serde(skip)]
    pub with_usage: u32,
    #[serde(skip)]
    pub breakdown: Breakdown,
    #[serde(skip)]
    pub(crate) errors: crate::history_errors::Failures,
    #[serde(skip)]
    pub extended: Extended,
    pub other_meter_rows: u32,
    pub counter_rows: u32,
    pub missing_key: u32,
    pub repeated_rows: u32,
    pub excluded_keys: u32,
    pub eligible_keys: u32,
    pub secondary_overlap: u32,
    /// Kimi: inputOther, cacheRead, output, cacheCreation, cacheWrite.
    /// Codex: input, cached input, output, reasoning output, total.
    /// Never sum across these columns.
    pub fields: [Counter; 5],
    /// Output only, by unambiguous primary event day at UTC+08:00.
    pub days: BTreeMap<String, Counter>,
}

type Key = [u8; 32];
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Extended {
    pub agent_files: usize,
    pub fork_files: usize,
    pub agent_keys: u32,
    pub fork_keys: u32,
    pub inherited: u32,
    pub held_rows: u32,
}
type Values = [Option<u64>; 5];

#[derive(Deserialize)]
struct Tag {
    #[serde(rename = "type")]
    kind: String,
}

// Project provenance independently of token values. A malformed meter must
// not hide a parent marker. Kimi uses agentId as part of its normal step key,
// whereas a Codex agent annotation contradicts the primary-session header.
#[derive(Deserialize)]
struct Lineage {
    #[serde(alias = "forkedFromId")]
    forked_from_id: Option<IgnoredAny>,
    #[serde(alias = "parentThreadId")]
    parent_thread_id: Option<IgnoredAny>,
    #[serde(alias = "parentSessionId")]
    parent_session_id: Option<IgnoredAny>,
    #[serde(alias = "parentAgentId")]
    parent_agent_id: Option<IgnoredAny>,
    #[serde(alias = "agentRole")]
    agent_role: Option<IgnoredAny>,
    #[serde(alias = "agentNickname")]
    agent_nickname: Option<IgnoredAny>,
    #[serde(alias = "agentId")]
    agent_id: Option<IgnoredAny>,
    #[serde(alias = "subAgent", alias = "sub_agent")]
    subagent: Option<IgnoredAny>,
}
impl Lineage {
    fn independent(&self, tool: Tool) -> bool {
        self.forked_from_id.is_none()
            && self.parent_thread_id.is_none()
            && self.parent_session_id.is_none()
            && self.parent_agent_id.is_none()
            && self.agent_role.is_none()
            && self.agent_nickname.is_none()
            && (tool == Tool::Kimi || self.agent_id.is_none())
            && self.subagent.is_none()
    }
}
#[derive(Deserialize)]
struct CodexLineage {
    payload: Object<Lineage>,
}
fn codex_context(line: &[u8]) -> bool {
    serde_json::from_slice::<Object<Lineage>>(line).is_ok_and(|v| v.0.independent(Tool::Codex))
        && serde_json::from_slice::<Object<CodexLineage>>(line)
            .is_ok_and(|v| v.0.payload.0.independent(Tool::Codex))
}

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "type")]
    kind: String,
    payload: Object<Origin>,
}
#[derive(Deserialize)]
struct Origin {
    id: String,
    source: String,
    session_id: Option<String>,
    thread_id: Option<String>,
}

// Codex marks noninteractive CLI runs as SessionSource::Exec. Only the
// full-history reader includes those rollouts, never the diagnostic or
// reviewed-import preflight.
fn app_source(source: &str, full_history: bool) -> bool {
    matches!(
        source,
        "cli" | "vscode" | "desktop" | "app-server" | "app_server"
    ) || (full_history && source == "exec")
}

fn main_session(line: &[u8]) -> Option<Key> {
    main_session_for_scope(line, false)
}

fn main_session_for_scope(line: &[u8], full_history: bool) -> Option<Key> {
    let Object(header) = serde_json::from_slice::<Object<Header>>(line).ok()?;
    let Object(p) = header.payload;
    (header.kind == "session_meta"
        && app_source(&p.source, full_history)
        && valid_identifier(&p.id)
        && [p.session_id, p.thread_id]
            .into_iter()
            .flatten()
            .all(|id| id == p.id)
        && codex_context(line))
    .then(|| identity_digest(Tool::Codex, &[&p.id]))
}

/// Check only the first line before reading further in a real Codex session.
/// Unknown origins, nested agents, aliases and fork metadata are not evidence
/// of an independently attributable main session.
pub fn codex_primary(header: &[u8]) -> bool {
    codex_header(header)
        .is_some_and(|line| line.len() <= MAX_LINE_BYTES && main_session(line).is_some())
}

/// Like the sample preflight, but without its 256 KiB diagnostic cap.
/// The file reader remains responsible for keeping the first row separate.
pub fn codex_history_primary(header: &[u8]) -> bool {
    codex_header(header).is_some_and(|line| main_session(line).is_some())
}

fn codex_header(header: &[u8]) -> Option<&[u8]> {
    let line = header.strip_suffix(b"\n").unwrap_or(header);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    (!line.contains(&b'\n')).then_some(line)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kimi {
    #[serde(rename = "type")]
    kind: String,
    agent_id: Option<String>,
    session_id: Option<String>,
    time: Option<Stamp>,
    event: Option<Object<Step>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    #[serde(rename = "type")]
    kind: String,
    session_id: Option<String>,
    agent_id: Option<String>,
    message_id: Option<String>,
    turn_id: Option<String>,
    uuid: Option<String>,
}
#[derive(Deserialize)]
struct KimiLineage {
    event: Object<Lineage>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpawnNotice {
    #[serde(rename = "type")]
    kind: String,
    parent_agent_id: String,
    subagent_id: String,
    session_id: Option<String>,
    #[serde(default)]
    usage: Presence,
    #[serde(default)]
    event: Presence,
}
#[derive(Deserialize)]
struct KimiReading {
    event: Object<StepReading>,
}
#[derive(Deserialize)]
struct StepReading {
    model: Option<String>,
    usage: Option<Object<Fields>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    input_other: Option<u64>,
    input_cache_read: Option<u64>,
    input_cache_creation: Option<u64>,
    input_cache_write: Option<u64>,
    output: Option<u64>,
}

#[derive(Deserialize)]
struct Codex {
    #[serde(rename = "type")]
    kind: String,
    timestamp: Option<Stamp>,
    payload: Option<Object<Payload>>,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    response_id: Option<String>,
    session_id: Option<String>,
    thread_id: Option<String>,
}
#[derive(Deserialize)]
struct CodexReading {
    payload: Object<PayloadReading>,
}
#[derive(Deserialize)]
struct MeterTags {
    #[serde(rename = "type")]
    kind: String,
    payload: Option<Object<MeterNames>>,
}
#[derive(Deserialize)]
struct MeterNames {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    usage: Presence,
    #[serde(default)]
    token_usage: Presence,
}

// Explicit null and a missing field have distinct semantics here. A malformed
// replay carrying a response key must not disappear from the conflict check.
#[derive(Default, Deserialize)]
#[serde(from = "IgnoredAny")]
struct Presence(bool);
impl From<IgnoredAny> for Presence {
    fn from(_: IgnoredAny) -> Self {
        Self(true)
    }
}

#[derive(Deserialize)]
struct PayloadReading {
    turn_id: Option<String>,
    model: Option<String>,
    usage: Option<Object<Usage>>,
    token_usage: Option<Object<Usage>>,
}
#[derive(Deserialize)]
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    input_tokens_details: Option<Object<InputDetails>>,
    reasoning_output_tokens: Option<u64>,
    output_tokens_details: Option<Object<OutputDetails>>,
    total_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct InputDetails {
    cached_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct OutputDetails {
    reasoning_tokens: Option<u64>,
}
impl Usage {
    fn checked(mut self) -> Option<Values> {
        // These are breakdowns of the same input and output counts. Never
        // add aliases together or infer missing subcounts by subtraction.
        if !agree(
            &mut self.cached_input_tokens,
            self.input_tokens_details.and_then(|d| d.0.cached_tokens),
        ) || !agree(
            &mut self.reasoning_output_tokens,
            self.output_tokens_details
                .and_then(|d| d.0.reasoning_tokens),
        ) {
            return None;
        }
        let (i, c, o, r, t) = (
            self.input_tokens?,
            self.cached_input_tokens?,
            self.output_tokens?,
            self.reasoning_output_tokens?,
            self.total_tokens?,
        );
        if i.checked_add(o)? != t || c > i || r > o {
            return None;
        }
        Some([Some(i), Some(c), Some(o), Some(r), Some(t)])
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stamp {
    Millis(i64),
    Text(String),
    Unknown(IgnoredAny),
}

fn event_time(source: Tool, stamp: Option<Stamp>) -> Option<i64> {
    let ms = match (source, stamp?) {
        (Tool::Kimi, Stamp::Millis(ms)) => ms,
        (Tool::Codex, Stamp::Text(text)) => {
            DateTime::parse_from_rfc3339(&text).ok()?.timestamp_millis()
        }
        _ => return None,
    };
    // Reject second-scale integers, stale placeholders and unknown units.
    (946_684_800_000..4_102_444_800_000)
        .contains(&ms)
        .then_some(ms)
}

fn day(ms: i64) -> Option<NaiveDate> {
    let instant = DateTime::<Utc>::from_timestamp_millis(ms)?;
    Some((instant + TimeDelta::hours(8)).date_naive())
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Projection {
    codex_message: Option<codex_content::Pending>,
    codex_clock: codex_response::Clock,
    content_links: codex_content::Links,
    model_links: model_links::Links,
    errors: crate::history_errors::Failures,
    owner: Option<Owner>,
    role: Role,
    node: Option<Node>,
    children: Vec<Node>,
    held_rows: u32,
    inherited: u32,
    full: bool,
    session: Option<Key>,
    agent: Option<Key>,
    lines: u32,
    invalid: u32,
    tail: u32,
    counter_rows: u32,
    other_meter_rows: u32,
    primary_rows: u32,
    with_usage: u32,
    missing_key: u32,
    #[serde(with = "crate::usage_snapshot::keyed")]
    groups: BTreeMap<Key, Group>,
}

enum Reject {
    Context,
    InvalidLine,
}
impl From<serde_json::Error> for Reject {
    fn from(_: serde_json::Error) -> Self {
        Self::InvalidLine
    }
}

fn label(source: Tool, field: Option<&str>) -> Option<Key> {
    field
        .filter(|v| !v.trim().is_empty())
        .map(|v| identity_digest(source, &[v]))
}

// An omitted value cannot contradict a previous record or erase its evidence.
fn agree<T: Eq>(known: &mut Option<T>, incoming: Option<T>) -> bool {
    if known.is_none() {
        *known = incoming;
        true
    } else {
        incoming.is_none() || *known == incoming
    }
}

fn bind(known: &mut Option<Key>, source: Tool, field: Option<&str>) -> Result<(), Reject> {
    if field.is_some_and(|s| !valid_identifier(s)) || !agree(known, label(source, field)) {
        return Err(Reject::Context);
    }
    Ok(())
}

impl Projection {
    fn kimi(&mut self, line: &[u8]) -> Result<(), Reject> {
        let Object(mut origin) = serde_json::from_slice::<Object<Lineage>>(line)?;
        // A main wire also announces workers it launched. The parent in a
        // spawn notice must be the owner of this wire, even if the first
        // metered step arrives later. Never accept a child meter this way.
        if origin.parent_agent_id.take().is_some() {
            let Object(notice) =
                serde_json::from_slice::<Object<SpawnNotice>>(line).map_err(|_| Reject::Context)?;
            if notice.kind != "subagent.spawned"
                || origin.agent_id.is_some()
                || !origin.independent(Tool::Kimi)
                || notice.usage.0
                || notice.event.0
                || !valid_identifier(&notice.subagent_id)
                || notice.subagent_id == notice.parent_agent_id
            {
                return Err(Reject::Context);
            }
            bind(&mut self.agent, Tool::Kimi, Some(&notice.parent_agent_id))?;
            bind(
                &mut self.session,
                Tool::Kimi,
                notice.session_id.as_deref().filter(|id| !id.is_empty()),
            )?;
            if let Some(node) = self.node {
                self.children.push(node.child(&notice.subagent_id));
            }
            return Ok(());
        }
        if !origin.independent(Tool::Kimi) {
            return Err(Reject::Context);
        }
        let Object(row) = serde_json::from_slice::<Object<Kimi>>(line)?;
        if matches!(row.kind.as_str(), "turn.ended" | "llm.request") {
            self.model_links.hint(&row, line);
        }
        if row.kind == "usage.record" {
            self.other_meter_rows = self.other_meter_rows.saturating_add(1);
        }
        if row.kind == "turn.ended"
            && let Some(agent) = self.node.map(Node::agent)
        {
            self.errors.kimi(line, agent, false);
        }
        if row.kind != "context.append_loop_event" {
            return Ok(());
        }
        let Some(Object(step)) = row.event.filter(|s| s.0.kind == "step.end") else {
            return Ok(());
        };
        let Object(ancestry) = serde_json::from_slice::<Object<KimiLineage>>(line)?;
        if !ancestry.event.0.independent(Tool::Kimi) {
            return Err(Reject::Context);
        }
        if let Some(agent) = self.node.map(Node::agent) {
            self.errors.kimi(line, agent, true);
        }
        self.primary_rows = self.primary_rows.saturating_add(1);
        let reading = serde_json::from_slice::<Object<KimiReading>>(line);
        if reading.as_ref().is_ok_and(|r| r.0.event.0.usage.is_some()) {
            self.with_usage = self.with_usage.saturating_add(1);
        }
        let ids = [
            row.agent_id.as_deref(),
            step.turn_id.as_deref(),
            step.message_id.as_deref(),
            step.uuid.as_deref(),
        ];
        let [Some(a), Some(b), Some(c), Some(d)] =
            ids.map(|part| part.filter(|s| valid_identifier(s)))
        else {
            self.missing_key = self.missing_key.saturating_add(1);
            return Ok(());
        };
        // Child-tool notifications and model hints are not step owners.
        // Bind only explicit labels on keyed terminal steps.
        bind(&mut self.agent, Tool::Kimi, Some(a))?;
        bind(&mut self.agent, Tool::Kimi, step.agent_id.as_deref())?;
        for session in [row.session_id.as_deref(), step.session_id.as_deref()] {
            bind(
                &mut self.session,
                Tool::Kimi,
                session.filter(|s| !s.trim().is_empty()),
            )?;
        }
        let (model, model_name, values) = match reading {
            Ok(Object(reading)) => {
                let Object(event) = reading.event;
                let values = event.usage.map(|Object(u)| {
                    [
                        u.input_other,
                        u.input_cache_read,
                        u.output,
                        u.input_cache_creation,
                        u.input_cache_write,
                    ]
                });
                (
                    label(Tool::Kimi, event.model.as_deref()),
                    event.model.as_deref().and_then(model_label),
                    values,
                )
            }
            Err(_) => {
                self.invalid = self.invalid.saturating_add(1);
                (None, None, None)
            }
        };
        let id = identity_digest(Tool::Kimi, &[a, b, c, d]);
        self.model_links.terminal(a, b, id, line);
        let at_ms = event_time(Tool::Kimi, row.time);
        let (generation_ms, first_ms) = step_timings(line);
        self.groups.entry(id).or_default().merge(Group {
            model,
            model_name,
            generation_ms,
            first_ms,
            values,
            at_ms,
            date: at_ms.and_then(day),
            primary: 1,
            conflict: values.is_none(),
            ..Group::default()
        });
        Ok(())
    }

    fn codex_header(&mut self, line: &[u8]) -> Result<(), Reject> {
        // A late header cannot retroactively authorize an earlier segment.
        if self.lines != 1 {
            if self.owner.is_some_and(|owner| owner.copied_header(line)) {
                return Ok(());
            }
            return Err(Reject::Context);
        }
        self.session = Some(main_session(line).ok_or(Reject::Context)?);
        Ok(())
    }

    fn codex(&mut self, line: &[u8]) -> Result<(), Reject> {
        // A message proof cannot cross an intervening row, including a
        // malformed line, a copied header, an unrelated tool or another turn.
        let previous = self.codex_message.take();
        // Dispatch in a single pass for the bulk of a real rollout (messages,
        // tool results, model metadata). Avoid projecting identities from it.
        let (primary, secondary, counter) = match serde_json::from_slice::<Object<MeterTags>>(line)
        {
            Ok(Object(tags)) => {
                if tags.kind == "session_meta" {
                    self.codex_clock = Default::default();
                    return self.codex_header(line);
                }
                let Some(Object(payload)) = tags.payload else {
                    // The missing payload could have carried a turn boundary.
                    self.codex_clock = Default::default();
                    return Ok(());
                };
                if !payload.usage.0 && !payload.token_usage.0 {
                    self.observe_codex_frame(&tags.kind, payload.kind.as_deref(), line);
                    self.codex_message = codex_content::advance(
                        previous,
                        &tags.kind,
                        payload.kind.as_deref(),
                        line,
                        self.session,
                    );
                } else if tags.kind != "token_usage_record"
                    || !payload.usage.0
                    || payload.token_usage.0
                {
                    // A receipt on a terminal event must not hide the
                    // cancellation/completion from a pending estimator.
                    self.codex_clock = Default::default();
                }
                if tags.kind == "event_msg"
                    && matches!(
                        payload.kind.as_deref(),
                        Some("task_complete" | "turn_aborted")
                    )
                    && let Some(owner) = self.owner
                    && codex_context(line)
                {
                    self.errors
                        .codex(line, owner.thread, owner.session, owner.role == Role::Main);
                }
                let counter =
                    tags.kind == "event_msg" && payload.kind.as_deref() == Some("token_count");
                (payload.usage.0, payload.token_usage.0, counter)
            }
            // A malformed header must still reject this file. A duplicate
            // usage key with an identifiable owner must poison that key.
            Err(_) => {
                self.codex_clock = Default::default();
                let Object(tag) = serde_json::from_slice::<Object<Tag>>(line)?;
                if tag.kind == "session_meta" {
                    return self.codex_header(line);
                }
                let Object(row) = serde_json::from_slice::<Object<Codex>>(line)?;
                let counter = row.kind == "event_msg"
                    && row
                        .payload
                        .is_some_and(|p| p.0.kind.as_deref() == Some("token_count"));
                (true, false, counter)
            }
        };
        self.counter_rows = self.counter_rows.saturating_add(u32::from(counter));
        if !primary && !secondary {
            return Ok(());
        }
        // A rejected or unkeyed primary must consume the current clock too.
        let clock = primary.then(|| std::mem::take(&mut self.codex_clock));
        let Object(row) = serde_json::from_slice::<Object<Codex>>(line)?;
        let Some(Object(p)) = row.payload else {
            return Ok(());
        };
        // A main session can contain notifications about *other* threads.
        // Only the header and actual meters assert ownership of these bytes.
        if !codex_context(line) {
            return Err(Reject::Context);
        }
        let reading = serde_json::from_slice::<Object<CodexReading>>(line)
            .ok()
            .map(|v| v.0.payload.0);
        if let Some(owner) = self.owner.filter(|owner| owner.role != Role::Main) {
            // A descendant can inherit conversation history, but the only
            // new billable evidence is a response bound to its own thread.
            if primary || p.thread_id.is_some() || p.session_id.is_some() {
                match owner.scope(p.thread_id.as_deref(), p.session_id.as_deref()) {
                    Scope::Independent => {}
                    scope => {
                        self.held_rows = self.held_rows.saturating_add(1);
                        if matches!(scope, Scope::Inherited) {
                            self.inherited = self.inherited.saturating_add(1);
                        }
                        return Ok(());
                    }
                }
            }
        } else {
            bind(&mut self.session, Tool::Codex, p.thread_id.as_deref())?;
            bind(&mut self.session, Tool::Codex, p.session_id.as_deref())?;
        }
        if reading.is_none() {
            self.invalid = self.invalid.saturating_add(1);
        }
        self.primary_rows = self.primary_rows.saturating_add(u32::from(primary));
        self.with_usage = self.with_usage.saturating_add(u32::from(primary));
        self.other_meter_rows = self.other_meter_rows.saturating_add(u32::from(secondary));
        let turn = label(
            Tool::Codex,
            reading.as_ref().and_then(|r| r.turn_id.as_deref()),
        );
        let Some(id) = p.response_id.as_deref().filter(|id| valid_identifier(id)) else {
            if primary {
                self.content_links.unkeyed(self.session, turn);
            }
            self.missing_key = self.missing_key.saturating_add(u32::from(primary));
            return Ok(());
        };
        let at_ms = event_time(Tool::Codex, row.timestamp);
        let date = at_ms.and_then(day);
        let model = label(
            Tool::Codex,
            reading.as_ref().and_then(|r| r.model.as_deref()),
        );
        let model_name = reading
            .as_ref()
            .and_then(|r| r.model.as_deref())
            .and_then(model_label);
        let identified_turn = reading
            .as_ref()
            .and_then(|r| r.turn_id.as_deref())
            .is_some_and(valid_identifier);
        let (usage, token_usage) = reading.map_or((None, None), |r| (r.usage, r.token_usage));
        let (generation_ms, first_ms, completed) = if primary
            && matches!(
                row.kind.as_str(),
                "token_usage_record" | "response.completed"
            ) {
            codex_timings(line)
        } else {
            (None, None, false)
        };
        let key = identity_digest(Tool::Codex, &[id]);
        let content = previous.and_then(|pending| {
            if !primary || secondary || row.kind != "token_usage_record" {
                return None;
            }
            pending.attach(&p, turn?, at_ms?)
        });
        if let Some(sample) = content {
            self.content_links.bind(sample, key);
        }
        let eligible = completed
            && !matches!(
                p.kind.as_deref(),
                Some(
                    "response.incomplete"
                        | "response.failed"
                        | "response.cancelled"
                        | "response.canceled"
                        | "incomplete"
                        | "failed"
                        | "cancelled"
                        | "canceled"
                        | "turn_aborted"
                )
            );
        let group = self.groups.entry(key).or_default();
        for (is_primary, present, meter) in
            [(true, primary, usage), (false, secondary, token_usage)]
        {
            if present {
                let values = meter.and_then(|Object(m)| m.checked());
                // A rejected response cannot be resurrected via another
                // clock (direct, first token or visible text) or an archive.
                let rejected = is_primary && !eligible;
                group.merge(Group {
                    turn,
                    model,
                    model_name: model_name.clone(),
                    content,
                    content_conflict: rejected,
                    time_conflict: rejected,
                    first_conflict: rejected,
                    // A second primary inside this single file might replay
                    // the same usage with a different request boundary.
                    estimate_conflict: rejected || (is_primary && group.primary > 0),
                    generation_ms: if is_primary { generation_ms } else { None },
                    first_ms: if is_primary { first_ms } else { None },
                    values,
                    conflict: values.is_none(),
                    date: if is_primary { date } else { None },
                    at_ms: if is_primary { at_ms } else { None },
                    primary: u32::from(is_primary),
                    secondary: !is_primary,
                    ..Group::default()
                });
            }
        }
        if let Some(clock) = clock
            && !secondary
            && row.kind == "token_usage_record"
            && eligible
            && p.thread_id.is_some()
            && p.session_id.is_some()
            && self.session.is_some()
            && model.is_some()
            && identified_turn
            && let (Some(at), Some(turn)) = (at_ms, turn)
        {
            self.codex_clock = clock.end_response(key, turn, at, group);
        }
        Ok(())
    }
}

// A task_complete clock belongs to the turn. Only response meters carry
// direct response timings and eligibility flags for local estimates.
fn codex_timings(line: &[u8]) -> (Option<u64>, Option<u64>, bool) {
    #[derive(Deserialize)]
    struct Envelope {
        payload: Object<Timing>,
    }
    #[derive(Deserialize)]
    struct Timing {
        generation_duration_ms: Option<Millis>,
        time_to_first_token_ms: Option<Millis>,
        status: Option<serde_json::Value>,
        failed: Option<bool>,
        #[serde(alias = "canceled")]
        cancelled: Option<bool>,
        incomplete_details: Option<IgnoredAny>,
        incomplete: Option<serde_json::Value>,
        #[serde(alias = "is_warmup")]
        warmup: Option<serde_json::Value>,
        #[serde(alias = "resample", alias = "is_resample", alias = "is_resampled")]
        resampled: Option<serde_json::Value>,
        #[serde(alias = "num_resamples")]
        resample_count: Option<serde_json::Value>,
    }
    let Ok(Object(row)) = serde_json::from_slice::<Object<Envelope>>(line) else {
        return (None, None, false);
    };
    let Object(timing) = row.payload;
    (
        timing.generation_duration_ms.and_then(Millis::value),
        timing.time_to_first_token_ms.and_then(Millis::value),
        timing.status.is_none_or(|s| s == "completed")
            && !timing.failed.unwrap_or(false)
            && !timing.cancelled.unwrap_or(false)
            && timing.incomplete_details.is_none()
            && timing.incomplete.is_none_or(|v| v.as_bool() == Some(false))
            && timing.warmup.is_none_or(|v| v.as_bool() == Some(false))
            && timing.resampled.is_none_or(|v| v.as_bool() == Some(false))
            && timing.resample_count.is_none_or(|v| v.as_u64() == Some(0)),
    )
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Millis {
    Value(u64),
    Invalid(IgnoredAny),
}
impl Millis {
    pub(crate) fn value(self) -> Option<u64> {
        match self {
            Self::Value(ms) => Some(ms),
            Self::Invalid(_) => None,
        }
    }
}

// Time is optional evidence. A malformed time never discards valid tokens.
fn step_timings(line: &[u8]) -> (Option<u64>, Option<u64>) {
    #[derive(Deserialize)]
    struct Envelope {
        event: Object<Duration>,
    }
    #[derive(Deserialize)]
    struct Duration {
        #[serde(rename = "llmStreamDurationMs")]
        stream: Option<Millis>,
        #[serde(rename = "llmFirstTokenLatencyMs")]
        first: Option<Millis>,
    }
    let Ok(Object(envelope)) = serde_json::from_slice::<Object<Envelope>>(line) else {
        return (None, None);
    };
    let Object(d) = envelope.event;
    (
        d.stream.and_then(Millis::value),
        d.first.and_then(Millis::value),
    )
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Group {
    content: Option<codex_content::Sample>,
    content_conflict: bool,
    estimate_ms: Option<u64>,
    estimate_conflict: bool,
    fallback: model_links::Hint,
    role: Option<Role>,
    model_name: Option<String>,
    generation_ms: Option<u64>,
    time_conflict: bool,
    first_ms: Option<u64>,
    first_conflict: bool,
    at_ms: Option<i64>,
    ambiguous_instant: bool,
    primary: u32,
    secondary: bool,
    conflict: bool,
    values: Option<Values>,
    session: Option<Key>,
    turn: Option<Key>,
    model: Option<Key>,
    date: Option<NaiveDate>,
    ambiguous_day: bool,
}
impl Group {
    // Merge a single observation or an entire file with the same rules.
    // Never emit totals here. A later archive can invalidate an earlier key.
    fn merge(&mut self, other: Group) {
        self.estimate_conflict |=
            other.estimate_conflict || !agree(&mut self.estimate_ms, other.estimate_ms);
        self.content_conflict |= other.content_conflict || !agree(&mut self.content, other.content);
        self.fallback.merge(other.fallback);
        self.conflict |= other.conflict
            || !agree(&mut self.role, other.role)
            || !agree(&mut self.session, other.session)
            || !agree(&mut self.turn, other.turn)
            || !agree(&mut self.model, other.model)
            || !agree(&mut self.values, other.values);
        if self.model_name.is_none() {
            self.model_name = other.model_name;
        }
        self.time_conflict |=
            other.time_conflict || !agree(&mut self.generation_ms, other.generation_ms);
        self.first_conflict |= other.first_conflict || !agree(&mut self.first_ms, other.first_ms);
        self.ambiguous_instant |= other.ambiguous_instant || !agree(&mut self.at_ms, other.at_ms);
        self.primary = self.primary.saturating_add(other.primary);
        self.secondary |= other.secondary;
        self.ambiguous_day |= other.ambiguous_day || !agree(&mut self.date, other.date);
    }

    fn count(self, report: &mut Report, source: Source, single_response: Option<bool>) {
        if self.primary == 0 {
            return;
        }
        report.repeated_rows = report.repeated_rows.saturating_add(self.primary - 1);
        report.secondary_overlap = report
            .secondary_overlap
            .saturating_add(u32::from(self.secondary));
        let Some(fields) = self
            .values
            .filter(|v| !self.conflict && v.iter().any(Option::is_some))
        else {
            report.excluded_keys = report.excluded_keys.saturating_add(1);
            return;
        };
        report.eligible_keys = report.eligible_keys.saturating_add(1);
        match self.role.unwrap_or_default() {
            Role::Main => {}
            Role::Agent => report.extended.agent_keys += 1,
            Role::Fork => report.extended.fork_keys += 1,
        }
        // A private, directly reported identifier remains private. Never
        // replace it with a public request label that looks like a result.
        let display = if self.model.is_some() {
            self.model_name
        } else {
            self.fallback.display()
        };
        let date = self.date.filter(|_| !self.ambiguous_day);
        let generation = self.generation_ms.filter(|_| !self.time_conflict);
        let at = self.at_ms.filter(|_| !self.ambiguous_instant);
        let first = self.first_ms.filter(|_| !self.first_conflict);
        if source == Source::Kimi {
            report
                .breakdown
                .add_kimi_at(date, display.as_deref(), fields, generation, at, first);
        } else {
            let content = self
                .content
                .filter(|_| !self.content_conflict && at.is_some() && date.is_some())
                .and_then(|sample| sample.checked(fields));
            report.breakdown.add_codex_at(
                date,
                display.as_deref(),
                fields,
                generation,
                at,
                first,
                content,
                single_response,
                self.estimate_ms
                    .filter(|_| !self.estimate_conflict && at.is_some() && date.is_some()),
            );
        }
        for (value, counter) in fields.into_iter().zip(&mut report.fields) {
            if let Some(v) = value {
                counter.add(v);
            }
        }
        if !self.ambiguous_day
            && let (Some(date), Some(output)) = (self.date, fields[2])
        {
            report.days.entry(date.to_string()).or_default().add(output);
        }
    }
}

/// A file-local, discardable projection. No raw line, label or file name
/// survives push(). Memory scales with distinct keys, not with replay count.
#[derive(Clone)]
pub struct Stage {
    source: Source,
    require_header: bool,
    held: bool,
    file: Projection,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Stage {
    // Only a full, accepted projection is reusable. The candidate supplies
    // the source on restore, never a log path or a self-declared source.
    pub(crate) fn save_projection(&self, out: impl std::io::Write) -> serde_json::Result<()> {
        serde_json::to_writer(out, &self.file)
    }

    pub(crate) fn restore_projection(source: Source, data: &[u8]) -> Option<Self> {
        let file: Projection = serde_json::from_slice(data).ok()?;
        if !file.full
            || !match source {
                Source::Codex => {
                    file.owner.is_some_and(|o| Some(o.thread) == file.session)
                        && file.node.is_none()
                }
                Source::Kimi => file.node.is_some() && file.owner.is_none(),
                _ => false,
            }
        {
            return None;
        }
        Some(Self {
            source,
            require_header: source == Source::Codex,
            held: false,
            file,
        })
    }
}

impl Stage {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn cache_weight(&self) -> usize {
        let file = &self.file;
        file.groups.len()
            + file.children.len()
            + file.errors.cache_weight()
            + file.content_links.cache_weight()
            + file.model_links.cache_weight()
    }

    /// Feed complete lines, including the first Codex session_meta envelope.
    /// The caller handles partial tails and any per-line memory budget.
    pub fn push(&mut self, line: &[u8]) {
        if self.held {
            return;
        }
        let file = &mut self.file;
        file.lines = file.lines.saturating_add(1);
        let accepted = if self.source == Source::Kimi {
            file.kimi(line)
        } else if self.require_header && file.lines == 1 {
            if file.full {
                file.owner = related::owner(line);
                file.role = file.owner.map_or(Role::Main, |v| v.role);
                file.session = file.owner.map(|v| v.thread);
            } else {
                file.session = main_session(line);
            }
            file.session.ok_or(Reject::Context).map(|_| ())
        } else {
            file.codex(line)
        };
        match accepted {
            Ok(()) => (),
            Err(Reject::InvalidLine) => {
                file.codex_clock = Default::default();
                file.invalid = file.invalid.saturating_add(1);
            }
            Err(Reject::Context) => self.held = true,
        }
    }

    /// Record a complete line the reader could not pass to the parser.
    pub fn invalid(&mut self) {
        self.file.codex_message = None;
        self.file.codex_clock = Default::default();
        if self.held {
            return;
        }
        if self.require_header && self.file.lines == 0 {
            self.held = true;
            return;
        }
        self.file.lines = self.file.lines.saturating_add(1);
        self.file.invalid = self.file.invalid.saturating_add(1);
    }

    /// The caller may stop the file early after an ownership contradiction.
    /// Committing it records only the rejection, never its earlier observations.
    pub fn held(&self) -> bool {
        self.held
    }
}

/// One read-only sweep of a single source, shared by current and archived files.
pub struct History {
    content_links: codex_content::Links,
    source: Source,
    family: Family,
    threads: related::Threads,
    pending: Vec<Projection>,
    report: Report,
    groups: BTreeMap<Key, Group>,
}

impl History {
    pub fn new(source: Source) -> Result<Self, Error> {
        if !matches!(source, Source::Kimi | Source::Codex) {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            content_links: codex_content::Links::default(),
            source,
            family: Family::default(),
            threads: related::Threads::default(),
            pending: Vec::new(),
            report: Report::default(),
            groups: BTreeMap::new(),
        })
    }

    /// Call codex_history_primary before allowing the reader to consume
    /// subsequent lines. Recheck the header here to bind the actual owner.
    pub fn stage(&self) -> Stage {
        Stage {
            source: self.source,
            require_header: self.source == Source::Codex,
            held: false,
            file: Projection::default(),
        }
    }

    pub(crate) fn full_stage(&self, kimi: Option<(&str, &str, &str)>) -> Stage {
        let mut stage = self.stage();
        stage.file.full = true;
        if let Some((workspace, session, agent)) = kimi {
            let node = Node::new(workspace, session, agent);
            stage.file.node = Some(node);
            stage.file.agent = Some(node.agent());
            if agent != "main" {
                stage.file.role = Role::Agent;
            }
        }
        stage
    }

    /// Call only after validating the file's read horizon and identity.
    /// A cancelled or changed file can simply drop its stage.
    pub fn commit(&mut self, stage: Stage) {
        let report = &mut self.report;
        let mut file = stage.file;
        if stage.source != self.source
            || stage.held
            || (stage.require_header && file.session.is_none())
        {
            report.rejected_files = report.rejected_files.saturating_add(1);
            report.held_contexts = report.held_contexts.saturating_add(1);
            return;
        }
        if self.source == Source::Kimi {
            std::mem::take(&mut file.model_links).apply(file.session, &mut file.groups);
        }
        report.files = report.files.saturating_add(1);
        if let Some(node) = file.node {
            self.family
                .register(node, file.session, std::mem::take(&mut file.children));
        }
        match file.role {
            Role::Main => {}
            Role::Agent => report.extended.agent_files += 1,
            Role::Fork => report.extended.fork_files += 1,
        }
        report.extended.held_rows = report.extended.held_rows.saturating_add(file.held_rows);
        report.extended.inherited = report.extended.inherited.saturating_add(file.inherited);
        report.lines = report.lines.saturating_add(file.lines);
        report.invalid = report.invalid.saturating_add(file.invalid);
        report.tail = report.tail.saturating_add(file.tail);
        report.primary_rows = report.primary_rows.saturating_add(file.primary_rows);
        report.with_usage = report.with_usage.saturating_add(file.with_usage);
        report.other_meter_rows = report
            .other_meter_rows
            .saturating_add(file.other_meter_rows);
        report.counter_rows = report.counter_rows.saturating_add(file.counter_rows);
        report.missing_key = report.missing_key.saturating_add(file.missing_key);
        if let Some(owner) = file.owner {
            self.threads.register(owner);
        }
        if file.full {
            self.pending.push(file);
        } else {
            self.content_links.merge(file.content_links);
            for (id, mut group) in file.groups {
                group.session = file.session;
                self.groups.entry(id).or_default().merge(group);
            }
        }
    }

    pub fn finish(mut self) -> Report {
        // Resolve the complete lineage graph before deduplication. A stale or
        // orphaned copy must never be able to invalidate a connected step.
        let mut receipts = BTreeMap::<(Key, Key), Group>::new();
        for mut file in self.pending {
            if file.node.is_some_and(|node| !self.family.connected(node))
                || file.owner.is_some_and(|owner| !self.threads.trusted(owner))
            {
                self.report.extended.held_rows = self
                    .report
                    .extended
                    .held_rows
                    .saturating_add(file.primary_rows);
                continue;
            }
            if file.node.is_some() {
                file.errors.bind_kimi(file.session);
            }
            self.report.errors.merge(file.errors);
            self.content_links.merge(file.content_links);
            for (id, mut group) in file.groups {
                group.session = file.session;
                group.role = Some(file.role);
                // A receipt may describe a worker response in the parent's
                // transcript. Only compare it with a primary from its thread.
                if group.primary == 0 {
                    if let Some(thread) = file.session {
                        receipts.entry((thread, id)).or_default().merge(group);
                    }
                } else {
                    self.groups.entry(id).or_default().merge(group);
                }
            }
        }
        let mut turns = codex_content::Turns::default();
        for (id, group) in &mut self.groups {
            if let Some(thread) = group.session
                && let Some(other) = receipts.remove(&(thread, *id))
            {
                group.merge(other);
            }
            if self.source == Source::Codex {
                turns.observe(group);
            }
        }
        // Join only after lineage resolution, receipt checks and replay
        // deduplication.
        for (id, mut group) in self.groups {
            group.content = group.content.filter(|s| {
                self.content_links.unique(*s, id)
                    && self.content_links.complete(group.session, group.turn)
            });
            // A verified multi-response turn explains why no message can
            // supply a per-request clock, even for rows without a message.
            let single_response = turns.single_response(&group);
            group.count(&mut self.report, self.source, single_response);
        }
        self.report
    }
}

/// Aggregate bounded diagnostic frames. Only this legacy format check accepts
/// headerless fragments. It is never evidence of a production client identity.
pub fn analyze(source: Source, files: &[&[u8]]) -> Result<Report, Error> {
    let mut history = History::new(source)?;
    if !(1..=MAX_FILES).contains(&files.len()) {
        return Err(Error::FileCount);
    }
    'files: for bytes in files {
        if bytes.is_empty() || bytes.len() > MAX_BYTES {
            history.report.rejected_files += 1;
            continue;
        }
        let mut stage = history.stage();
        stage.require_header = false;
        for (n, raw) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
            let complete = raw.strip_suffix(b"\n");
            let line = complete.map_or(raw, |text| text.strip_suffix(b"\r").unwrap_or(text));
            if n >= MAX_LINES || line.len() > MAX_LINE_BYTES {
                history.report.rejected_files += 1;
                continue 'files;
            }
            if complete.is_none() {
                stage.file.tail = 1;
                break;
            }
            stage.push(line);
            if stage.held() {
                break;
            }
        }
        history.commit(stage);
    }
    Ok(history.finish())
}
