//! Anonymous observations from App *or* IDE transcripts. No ledger, file
//! access or billing attestation. Unknown message bodies are skipped by serde.
//! A file is staged until its source, version and pinned bytes are accepted.
use crate::{
    antigravity_inspect::{self, inspect_line},
    json_object::Object,
    kimi::valid_identifier,
    monitor::{Tool, identity_digest},
    sync::Source,
    usage_breakdown::{Breakdown, app_model_label, model_label},
    usage_snapshot::{Counter, Millis},
};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::collections::BTreeMap;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod app_timing;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use app_timing::Timings;

type Key = [u8; 32];
type Counts = [Option<u64>; 5];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub files: u32,
    pub rejected_files: u32,
    pub lines: u32,
    pub invalid: u32,
    pub primary_rows: u32,
    pub counter_rows: u32,
    pub missing_key: u32,
    pub repeated_rows: u32,
    pub excluded_keys: u32,
    pub eligible_keys: u32,
    pub native_keys: u32,
    pub role_source: u32,
    pub unknown_source: u32,
    pub with_response: u32,
    pub with_model: u32,
    pub with_usage: u32,
    pub held_rows: u32,
    /// Native: reported input, cache read, reported output, unknown, unknown.
    /// Standard response: inclusive input, cache read, inclusive output, thoughts, total.
    /// The native counters are never combined with standard responses or with each other.
    pub fields: [Counter; 5],
    pub days: BTreeMap<String, Counter>,
    #[serde(skip)]
    pub breakdown: Breakdown,
    #[serde(skip)]
    pub(crate) errors: crate::history_errors::Failures,
}

pub struct History {
    source: Source,
    report: Report,
    steps: Totals,
    responses: Totals,
}
#[derive(Clone)]
pub struct Stage {
    source: Source,
    conversation: Option<String>,
    version: Option<String>,
    rejected: bool,
    report: Box<Report>,
    steps: Totals,
    responses: Totals,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Totals {
    rows: u32,
    missing: u32,
    #[serde(with = "crate::usage_snapshot::keyed")]
    groups: BTreeMap<Key, Group>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Group {
    rows: u32,
    excluded: bool,
    model: Option<Key>,
    public_model: Option<String>,
    session: Option<Key>,
    values: Option<Counts>,
    instant: Option<DateTime<Utc>>,
    date: Option<NaiveDate>,
    ambiguous_day: bool,
    reported_at: Option<i64>,
    ambiguous_instant: bool,
    generation_ms: Option<u64>,
    ambiguous_timing: bool,
    native_stream: bool,
    first_ms: Option<u64>,
    ambiguous_first: bool,
}

fn agree<T: Eq>(old: &mut Option<T>, new: Option<T>) -> bool {
    if old.is_none() {
        *old = new;
        true
    } else {
        new.is_none() || *old == new
    }
}

impl Group {
    fn merge(&mut self, incoming: Self) {
        self.rows = self.rows.saturating_add(incoming.rows);
        self.excluded |= incoming.excluded
            || !agree(&mut self.values, incoming.values)
            || !agree(&mut self.session, incoming.session)
            || !agree(&mut self.model, incoming.model)
            || !agree(&mut self.public_model, incoming.public_model)
            || !agree(&mut self.instant, incoming.instant);
        self.ambiguous_instant |=
            incoming.ambiguous_instant || !agree(&mut self.reported_at, incoming.reported_at);
        self.ambiguous_day |= incoming.ambiguous_day || !agree(&mut self.date, incoming.date);
        self.ambiguous_timing |=
            incoming.ambiguous_timing || !agree(&mut self.generation_ms, incoming.generation_ms);
        self.native_stream |= incoming.native_stream;
        self.ambiguous_first |=
            incoming.ambiguous_first || !agree(&mut self.first_ms, incoming.first_ms);
    }
}

impl Totals {
    fn add(&mut self, key: Option<Key>, reading: Option<Group>) {
        self.rows = self.rows.saturating_add(1);
        let Some(key) = key else {
            self.missing = self.missing.saturating_add(1);
            return;
        };
        let mut group = reading.unwrap_or_else(|| Group {
            excluded: true,
            ..Group::default()
        });
        group.rows = 1;
        self.groups.entry(key).or_default().merge(group);
    }

    fn merge(&mut self, other: Self) {
        self.rows = self.rows.saturating_add(other.rows);
        self.missing = self.missing.saturating_add(other.missing);
        for (key, group) in other.groups {
            self.groups.entry(key).or_default().merge(group);
        }
    }

    fn apply(self, r: &mut Report, native: bool) {
        r.primary_rows = self.rows;
        r.missing_key = self.missing;
        for group in self.groups.into_values() {
            r.repeated_rows = r.repeated_rows.saturating_add(group.rows.saturating_sub(1));
            let Some(values) = group.values.filter(|_| !group.excluded) else {
                r.excluded_keys = r.excluded_keys.saturating_add(1);
                continue;
            };
            r.eligible_keys = r.eligible_keys.saturating_add(1);
            for (counter, value) in r.fields.iter_mut().zip(values) {
                if let Some(v) = value {
                    counter.add(v);
                }
            }
            let date = group.date.filter(|_| !group.ambiguous_day);
            let add = if native && group.native_stream {
                Breakdown::add_native_stream_at
            } else if native {
                Breakdown::add_native_at
            } else {
                Breakdown::add_at
            };
            add(
                &mut r.breakdown,
                date,
                group.public_model.as_deref(),
                values,
                group.generation_ms.filter(|_| !group.ambiguous_timing),
                group
                    .instant
                    .map(|t| t.timestamp_millis())
                    .or(group.reported_at)
                    .filter(|_| !group.ambiguous_instant),
                group.first_ms.filter(|_| !group.ambiguous_first),
            );
            if let (Some(date), Some(output)) = (date, values[2]) {
                r.days.entry(date.to_string()).or_default().add(output);
            }
        }
    }
}

impl History {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            report: Report::default(),
            steps: Totals::default(),
            responses: Totals::default(),
        }
    }
    pub fn stage(&self) -> Stage {
        self.stage_for("")
    }
    /// Only the native directory walker supplies the conversation label.
    /// A response ID cannot be inferred from text, ordering or wall time.
    pub fn stage_for(&self, conversation_id: &str) -> Stage {
        Stage {
            source: self.source,
            conversation: valid_identifier(conversation_id).then(|| conversation_id.to_owned()),
            version: None,
            rejected: !self.source.is_antigravity(),
            report: Box::default(),
            steps: Totals::default(),
            responses: Totals::default(),
        }
    }
    pub fn commit(&mut self, stage: Stage) {
        let r = &mut self.report;
        if stage.rejected || stage.source != self.source {
            r.rejected_files = r.rejected_files.saturating_add(1);
            return;
        }
        r.files = r.files.saturating_add(1);
        let s = stage.report;
        r.lines = r.lines.saturating_add(s.lines);
        r.invalid = r.invalid.saturating_add(s.invalid);
        r.counter_rows = r.counter_rows.saturating_add(s.counter_rows);
        r.role_source = r.role_source.saturating_add(s.role_source);
        r.unknown_source = r.unknown_source.saturating_add(s.unknown_source);
        r.with_response = r.with_response.saturating_add(s.with_response);
        r.with_model = r.with_model.saturating_add(s.with_model);
        r.with_usage = r.with_usage.saturating_add(s.with_usage);
        r.held_rows = r.held_rows.saturating_add(s.held_rows);
        r.errors.merge(s.errors);
        self.steps.merge(stage.steps);
        self.responses.merge(stage.responses);
    }
    pub fn finish(self) -> Report {
        let mut r = self.report;
        // The two identity domains cannot prove that they are disjoint.
        // Even an invalid native replay must not enable a second metering path.
        if self.steps.rows > 0 {
            r.held_rows = r.held_rows.saturating_add(self.responses.rows);
            self.steps.apply(&mut r, true);
            r.native_keys = r.eligible_keys;
        } else {
            self.responses.apply(&mut r, false);
        }
        r
    }
}

fn tag(value: Option<&str>, expected: &str) -> bool {
    value.is_some_and(|s| s.eq_ignore_ascii_case(expected))
}

#[derive(Deserialize)]
struct Planner {
    #[serde(rename = "type")]
    kind: Option<String>,
    source: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
struct StepIndex {
    step_index: u64,
}

#[derive(Deserialize)]
struct NativeFields {
    input_tokens: Option<IgnoredAny>,
    cache_read_tokens: Option<IgnoredAny>,
    output_tokens: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Native {
    created_at: String,
    model: String,
    input_tokens: u64,
    cache_read_tokens: u64,
    output_tokens: u64,
}

// Parse generation time independently. Only a duration explicitly scoped to
// generation at the meter itself is useful. "durationMs", timestamps and
// parent-envelope latency can include queueing, tool calls or user waits.
#[derive(Deserialize)]
struct Timing {
    #[serde(alias = "generationDurationMs")]
    generation_duration_ms: Option<Millis>,
    #[serde(alias = "timeToFirstTokenMs")]
    time_to_first_token_ms: Option<Millis>,
    #[serde(alias = "usageMetadata", alias = "usage_metadata")]
    usage: Option<IgnoredAny>,
    payload: Option<Box<Object<Timing>>>,
    response: Option<Box<Object<Timing>>>,
}

impl Group {
    fn observe_generation(&mut self, line: &[u8], native: bool) {
        let Ok(Object(timing)) = serde_json::from_slice::<Object<Timing>>(line) else {
            self.ambiguous_timing = true;
            self.ambiguous_first = true;
            return;
        };
        let mut item = timing;
        if !native {
            while item.usage.is_none() {
                let Some(next) = item.payload.or(item.response) else {
                    return;
                };
                item = next.0;
            }
        }
        self.ambiguous_timing |= matches!(item.generation_duration_ms, Some(Millis::Invalid(_)));
        self.ambiguous_first |= matches!(item.time_to_first_token_ms, Some(Millis::Invalid(_)));
        self.generation_ms = item.generation_duration_ms.and_then(Millis::value);
        self.first_ms = item.time_to_first_token_ms.and_then(Millis::value);
    }
}

// UTC+8, as for the Kimi and Codex history. Reject unknown time units.
fn timestamp(text: &str) -> Option<DateTime<Utc>> {
    let t = DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc);
    (946_684_800_000..4_102_444_800_000)
        .contains(&t.timestamp_millis())
        .then_some(t)
}
fn date(t: DateTime<Utc>) -> NaiveDate {
    (t + TimeDelta::hours(8)).date_naive()
}

#[derive(Deserialize)]
struct Context {
    #[serde(alias = "conversationId")]
    conversation_id: Option<String>,
    #[serde(alias = "sessionId")]
    session_id: Option<String>,
    #[serde(alias = "parentAgentId")]
    parent_agent_id: Option<IgnoredAny>,
    #[serde(alias = "parentSessionId")]
    parent_session_id: Option<IgnoredAny>,
    #[serde(alias = "parentResponseId")]
    parent_response_id: Option<IgnoredAny>,
    #[serde(alias = "parentConversationId")]
    parent_conversation_id: Option<IgnoredAny>,
    #[serde(alias = "rootConversationId")]
    root_conversation_id: Option<IgnoredAny>,
    #[serde(alias = "isCumulative")]
    is_cumulative: Option<bool>,
    cumulative: Option<bool>,
}
impl Context {
    fn session(&self, tool: Tool, expected: Option<&str>) -> Option<Option<Key>> {
        if self.parent_agent_id.is_some()
            || self.parent_conversation_id.is_some()
            || self.parent_response_id.is_some()
            || self.parent_session_id.is_some()
            || self.root_conversation_id.is_some()
            || self.is_cumulative == Some(true)
            || self.cumulative == Some(true)
        {
            return None;
        }
        let mut known = expected.map(|id| identity_digest(tool, &[id]));
        for label in [self.session_id.as_deref(), self.conversation_id.as_deref()]
            .into_iter()
            .flatten()
        {
            if !valid_identifier(label) || !agree(&mut known, Some(identity_digest(tool, &[label])))
            {
                return None;
            }
        }
        Some(known)
    }
}

// App planner steps omit the version on Helium. Their matching generation
// metadata reports gemini-4-helium. Keep these aliases local to the planner.
// Deduplication still compares the original identities, even for steps
// which share the same public label.
pub(crate) fn planner_model_label(tool: Tool, raw: &str) -> Option<String> {
    if tool != Tool::AntigravityApp {
        return model_label(raw);
    }
    app_model_label(match raw {
        "gemini-helium" => "gemini-4-helium",
        "gemini-helium-low" => "gemini-4-helium-low",
        "gemini-helium-medium" => "gemini-4-helium-medium",
        "gemini-helium-high" => "gemini-4-helium-high",
        "gemini-helium-xhigh" => "gemini-4-helium-xhigh",
        _ => raw,
    })
}

fn native(tool: Tool, line: &[u8], expected: Option<&str>) -> Option<Group> {
    let Object(scope) = serde_json::from_slice::<Object<Context>>(line).ok()?;
    let session = scope.session(tool, expected)?;
    let Object(n) = serde_json::from_slice::<Object<Native>>(line).ok()?;
    let instant = timestamp(&n.created_at)?;
    if n.model.trim().is_empty() {
        return None;
    }
    let mut result = Group {
        model: Some(identity_digest(tool, &[&n.model])),
        public_model: planner_model_label(tool, &n.model),
        session,
        instant: Some(instant),
        date: Some(date(instant)),
        values: Some([
            Some(n.input_tokens),
            Some(n.cache_read_tokens),
            Some(n.output_tokens),
            None,
            None,
        ]),
        ..Default::default()
    };
    result.observe_generation(line, true);
    Some(result)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Stage {
    // No conversation ID or DB path is serialized. Error buckets require
    // their own identity map because Report omits it on the display wire.
    pub(crate) fn save_projection(&self, out: impl std::io::Write) -> serde_json::Result<()> {
        serde_json::to_writer(
            out,
            &(
                &self.version,
                &self.report,
                &self.report.errors,
                &self.steps,
                &self.responses,
            ),
        )
    }

    pub(crate) fn restore_projection(data: &[u8]) -> Option<Self> {
        let (version, mut report, errors, steps, responses): (
            Option<String>,
            Box<Report>,
            _,
            Totals,
            Totals,
        ) = serde_json::from_slice(data).ok()?;
        if version
            .as_deref()
            .is_some_and(|v| !antigravity_inspect::valid_version(v))
        {
            return None;
        }
        report.errors = errors;
        Some(Self {
            source: Source::AntigravityApp,
            conversation: None,
            version,
            rejected: false,
            report,
            steps,
            responses,
        })
    }
}

impl Stage {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn cache_weight(&self) -> usize {
        self.steps.groups.len() + self.responses.groups.len() + self.report.errors.cache_weight()
    }

    // Keep the validated numeric client version: appended rows must agree
    // with earlier declarations. Only fresh discovery supplies a conversation.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn projected(&self, fresh: Option<&mut Self>) -> Self {
        Self {
            conversation: fresh.and_then(|s| s.conversation.take()),
            ..self.clone()
        }
    }

    pub fn rejected(&self) -> bool {
        self.rejected
    }
    pub fn invalid(&mut self) {
        self.report.lines = self.report.lines.saturating_add(1);
        self.report.invalid = self.report.invalid.saturating_add(1);
    }
    pub fn push(&mut self, line: &[u8]) {
        if self.rejected {
            return;
        }
        let tool = if self.source == Source::AntigravityApp {
            Tool::AntigravityApp
        } else {
            Tool::AntigravityIde
        };
        let mut shape = antigravity_inspect::Report::default();
        if inspect_line(
            self.source,
            line,
            &mut self.version,
            &mut shape,
            antigravity_inspect::Mode::History,
        )
        .is_err()
        {
            self.rejected = true;
            return;
        }
        let r = &mut self.report;
        r.lines = r.lines.saturating_add(1);
        r.invalid = r.invalid.saturating_add(shape.invalid);
        r.role_source = r.role_source.saturating_add(shape.role_source);
        r.unknown_source = r.unknown_source.saturating_add(shape.unknown_source);
        r.with_response = r.with_response.saturating_add(shape.with_response);
        r.with_model = r.with_model.saturating_add(shape.with_model);
        r.with_usage = r.with_usage.saturating_add(shape.with_usage);
        r.counter_rows = r.counter_rows.saturating_add(shape.cumulative);
        if shape.unknown_source != 0 {
            return;
        }
        if let Ok(Object(p)) = serde_json::from_slice::<Object<Planner>>(line)
            && tag(p.kind.as_deref(), "PLANNER_RESPONSE")
        {
            if !tag(p.status.as_deref(), "DONE") || !tag(p.source.as_deref(), "MODEL") {
                if tag(p.source.as_deref(), "MODEL")
                    && shape.invalid == 0
                    && shape.with_parent == 0
                    && shape.cumulative == 0
                    && let (Some(conversation), Some(status)) =
                        (self.conversation.as_deref(), p.status.as_deref())
                    && let Ok(Object(context)) = serde_json::from_slice::<Object<Context>>(line)
                    && context.session(tool, Some(conversation)).is_some()
                {
                    r.errors.planner(line, tool, conversation, status);
                }
                r.held_rows = r.held_rows.saturating_add(1);
                return;
            }
            // A numbered step carries its own top-level counters. In real
            // transcripts cache_read_tokens can exceed input_tokens.
            if shape.with_usage == 0
                && serde_json::from_slice::<Object<NativeFields>>(line).is_ok_and(|Object(f)| {
                    f.input_tokens.is_some()
                        || f.cache_read_tokens.is_some()
                        || f.output_tokens.is_some()
                })
            {
                r.with_usage = r.with_usage.saturating_add(1);
            }
            let expected = self.conversation.as_deref();
            let key = expected.and_then(|id| {
                let Object(index) = serde_json::from_slice::<Object<StepIndex>>(line).ok()?;
                Some(identity_digest(tool, &[id, &index.step_index.to_string()]))
            });
            let reading = if shape.invalid == 0 && shape.with_parent == 0 && shape.cumulative == 0 {
                native(tool, line, expected)
            } else {
                None
            };
            self.steps.add(key, reading);
            return;
        }
        if shape.cumulative != 0 || (shape.with_usage == 0 && shape.invalid == 0) {
            return;
        }
        self.response(tool, line, &shape);
    }
}

// Keep response provenance separate from the typed meter. A malformed
// duplicate of a previously valid response still invalidates its key.
// Only the three explicitly supported paths can contain a response.
#[derive(Deserialize)]
struct Envelope<M> {
    #[serde(rename = "type", alias = "kind")]
    kind: Option<String>,
    source: Option<String>,
    #[serde(alias = "responseId")]
    response_id: Option<String>,
    #[serde(
        alias = "modelName",
        alias = "model_name",
        alias = "modelVersion",
        alias = "model_version"
    )]
    model: Option<String>,
    #[serde(alias = "created_at", alias = "createTime", alias = "create_time")]
    timestamp: Option<String>,
    #[serde(alias = "usageMetadata", alias = "usage_metadata")]
    usage: Option<M>,
    payload: Option<Box<Object<Envelope<M>>>>,
    response: Option<Box<Object<Envelope<M>>>>,
    #[serde(alias = "parentAgentId")]
    parent_agent_id: Option<IgnoredAny>,
    #[serde(alias = "parentSessionId")]
    parent_session_id: Option<IgnoredAny>,
    #[serde(alias = "parentResponseId")]
    parent_response_id: Option<IgnoredAny>,
    #[serde(alias = "conversationId")]
    conversation_id: Option<String>,
    #[serde(alias = "sessionId")]
    session_id: Option<String>,
    #[serde(alias = "isCumulative")]
    is_cumulative: Option<bool>,
    cumulative: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Meter {
    #[serde(
        rename = "promptTokenCount",
        alias = "input_tokens",
        alias = "inputTokens",
        alias = "inputTokenCount",
        alias = "prompt_token_count"
    )]
    prompt: u64,
    #[serde(
        rename = "cachedContentTokenCount",
        alias = "cached_input_tokens",
        alias = "cached_content_token_count"
    )]
    cache: Option<u64>,
    #[serde(alias = "outputTokens", alias = "outputTokenCount")]
    output_tokens: Option<u64>,
    #[serde(alias = "candidatesTokenCount")]
    candidates_token_count: Option<u64>,
    #[serde(alias = "thoughtsTokenCount")]
    thoughts_token_count: Option<u64>,
    reasoning_output_tokens: Option<u64>,
    #[serde(alias = "toolUsePromptTokenCount")]
    tool_use_prompt_token_count: Option<u64>,
    #[serde(
        rename = "totalTokenCount",
        alias = "total_tokens",
        alias = "totalTokens",
        alias = "total_token_count"
    )]
    total: u64,
    // Ignore the Google modality breakdowns. Unknown numeric dialects
    // must not be silently combined with a familiar subset of fields.
    #[serde(rename = "promptTokensDetails", alias = "prompt_tokens_details")]
    _prompt_details: Option<IgnoredAny>,
    #[serde(rename = "cacheTokensDetails", alias = "cache_tokens_details")]
    _cache_details: Option<IgnoredAny>,
    #[serde(
        rename = "candidatesTokensDetails",
        alias = "candidates_tokens_details"
    )]
    _candidate_details: Option<IgnoredAny>,
    #[serde(
        rename = "toolUsePromptTokensDetails",
        alias = "tool_use_prompt_tokens_details"
    )]
    _tool_details: Option<IgnoredAny>,
    #[serde(rename = "serviceTier", alias = "service_tier")]
    _service_tier: Option<IgnoredAny>,
}
impl Meter {
    fn counts(&self) -> Option<Counts> {
        if self.cache.is_some_and(|v| v > self.prompt) {
            return None;
        }
        let (input, output, reasoning) = match (self.candidates_token_count, self.output_tokens) {
            (Some(candidates), None) if self.reasoning_output_tokens.is_none() => {
                // Google GenerateContentResponse. The cached part is
                // already included in promptTokenCount. The equality
                // below must hold without inferring any missing bucket.
                let input = self
                    .prompt
                    .checked_add(self.tool_use_prompt_token_count.unwrap_or(0))?;
                let output = candidates.checked_add(self.thoughts_token_count.unwrap_or(0))?;
                (input, output, self.thoughts_token_count)
            }
            (None, Some(output))
                if self.thoughts_token_count.is_none()
                    && self.tool_use_prompt_token_count.is_none()
                    && self.reasoning_output_tokens.is_none_or(|v| v <= output) =>
            {
                (self.prompt, output, self.reasoning_output_tokens)
            }
            _ => return None,
        };
        (input.checked_add(output)? == self.total).then_some([
            Some(input),
            self.cache,
            Some(output),
            reasoning,
            Some(self.total),
        ])
    }
}

impl<M> Envelope<M> {
    fn path(&self) -> Option<Vec<&Self>> {
        let mut path = vec![self];
        let mut last = self;
        if let Some(payload) = &self.payload {
            if self.response.is_some() || payload.0.payload.is_some() {
                return None;
            }
            last = &payload.0;
            path.push(last);
        }
        if let Some(response) = &last.response {
            if response.0.payload.is_some() || response.0.response.is_some() {
                return None;
            }
            path.push(&response.0);
        }
        Some(path)
    }
    fn forbidden(&self) -> bool {
        self.source.as_deref().is_some_and(|s| {
            ["user", "tool", "system"]
                .iter()
                .any(|v| s.eq_ignore_ascii_case(v))
        }) || self.kind.as_deref().is_some_and(|s| {
            ![
                "response",
                "response.completed",
                "generateContentResponse",
                "model_response",
                "assistant",
                "message",
                "completion",
                "generate_content_response",
            ]
            .iter()
            .any(|v| s.eq_ignore_ascii_case(v))
        }) || self.parent_agent_id.is_some()
            || self.parent_session_id.is_some()
            || self.parent_response_id.is_some()
            || self.is_cumulative == Some(true)
            || self.cumulative == Some(true)
    }
}

fn response_group(tool: Tool, line: &[u8], id: &str) -> Option<Group> {
    let Object(envelope) = serde_json::from_slice::<Object<Envelope<Object<Meter>>>>(line).ok()?;
    let mut result = Group::default();
    for item in envelope.path()? {
        if item.forbidden() || item.response_id.as_deref().is_some_and(|other| other != id) {
            return None;
        }
        for label in [item.conversation_id.as_deref(), item.session_id.as_deref()]
            .into_iter()
            .flatten()
        {
            if !valid_identifier(label)
                || !agree(&mut result.session, Some(identity_digest(tool, &[label])))
            {
                return None;
            }
        }
        if let Some(model) = &item.model
            && (model.trim().is_empty()
                || !agree(&mut result.model, Some(identity_digest(tool, &[model])))
                || !agree(&mut result.public_model, model_label(model)))
        {
            return None;
        }
        if let Some(when) = item.timestamp.as_deref().and_then(timestamp) {
            result.ambiguous_day |= !agree(&mut result.date, Some(date(when)));
            result.ambiguous_instant |=
                !agree(&mut result.reported_at, Some(when.timestamp_millis()));
        }
        if let Some(Object(meter)) = &item.usage {
            if result.values.is_some() || item.response_id.as_deref() != Some(id) {
                return None;
            }
            result.values = Some(meter.counts()?);
        }
    }
    result.values?;
    result.observe_generation(line, false);
    Some(result)
}

impl Stage {
    fn response(&mut self, tool: Tool, line: &[u8], shape: &antigravity_inspect::Report) {
        let Ok(Object(header)) = serde_json::from_slice::<Object<Envelope<IgnoredAny>>>(line)
        else {
            self.report.held_rows = self.report.held_rows.saturating_add(1);
            return;
        };
        let Some(path) = header.path() else {
            self.report.held_rows = self.report.held_rows.saturating_add(1);
            return;
        };
        let Some(item) = path.iter().find(|v| v.usage.is_some()) else {
            if shape.with_usage > 0 {
                self.report.held_rows = self.report.held_rows.saturating_add(1);
            }
            return;
        };
        let id = item.response_id.as_deref().filter(|s| valid_identifier(s));
        let key = id.map(|s| identity_digest(tool, &[s]));
        let reading = if shape.invalid == 0 && shape.with_parent == 0 {
            id.and_then(|id| response_group(tool, line, id))
        } else {
            None
        };
        self.responses.add(key, reading);
    }
}
