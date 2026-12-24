//! One-shot, read-only shape inspection of an explicitly authorized test
//! transcript. For files the caller supplies the exact client and version.
//! A memory-only shape check can also be run without an installed version.
//! Neither path discovers homes, follows appends, grants capabilities or books usage.
use crate::{
    kimi::wire_file::{MAX_LINE_BYTES, Selection, unix::open_file},
    sync::Source,
};
use serde::{
    Deserializer, Serialize,
    de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use std::{
    collections::BTreeSet,
    fmt,
    fs::{File, Metadata},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LINES: u32 = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidSelection,
    MismatchedClient,
    Unavailable,
    Changed,
    TooLarge,
}

/// Counts are numbers of complete records, never token amounts or durations.
/// The four categories with_usage/without_usage/unknown/invalid partition
/// lines. Presence counters can overlap and do not establish field semantics.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub lines: u32,
    pub partial_tail: bool,
    pub invalid: u32,
    pub unknown: u32,
    pub without_usage: u32,
    pub with_usage: u32,
    pub usage_metadata: u32,
    pub cumulative: u32,
    pub input: u32,
    pub output: u32,
    pub total: u32,
    pub cache_read: u32,
    pub cache_write: u32,
    pub with_session: u32,
    pub with_response: u32,
    pub with_parent: u32,
    pub with_model: u32,
    pub with_timestamp: u32,
    pub with_duration: u32,
    pub role_source: u32,
    /// Subset of unknown. An unrecognized event origin quarantines the row.
    pub unknown_source: u32,
    pub with_client: u32,
    pub with_client_version: u32,
    pub thoughts: u32,
}

#[derive(Default)]
struct Shape {
    known: bool,
    mismatch: bool,
    container: bool,
    usage_metadata: bool,
    cumulative: bool,
    input: bool,
    output: bool,
    total: bool,
    cache_read: bool,
    cache_write: bool,
    session: bool,
    response: bool,
    parent: bool,
    model: bool,
    timestamp: bool,
    duration: bool,
    role_source: bool,
    unknown_source: bool,
    client: bool,
    client_version: bool,
    thoughts: bool,
}

impl Report {
    fn include(&mut self, row: Shape) {
        if row.unknown_source {
            self.unknown += 1;
            self.unknown_source += 1;
            return;
        }
        if row.input || row.output || row.total || row.cache_read || row.cache_write || row.thoughts
        {
            self.with_usage += 1;
        } else if row.known && !row.container {
            self.without_usage += 1;
        } else {
            self.unknown += 1;
        }
        self.usage_metadata += u32::from(row.usage_metadata);
        self.cumulative += u32::from(row.cumulative);
        self.input += u32::from(row.input);
        self.output += u32::from(row.output);
        self.total += u32::from(row.total);
        self.cache_read += u32::from(row.cache_read);
        self.cache_write += u32::from(row.cache_write);
        self.with_session += u32::from(row.session);
        self.with_response += u32::from(row.response);
        self.with_parent += u32::from(row.parent);
        self.with_model += u32::from(row.model);
        self.with_timestamp += u32::from(row.timestamp);
        self.with_duration += u32::from(row.duration);
        self.role_source += u32::from(row.role_source);
        self.with_client += u32::from(row.client);
        self.with_client_version += u32::from(row.client_version);
        self.thoughts += u32::from(row.thoughts);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    Record,
    Payload,
    Response,
    Meter,
    // On the second pass a malformed source value is opaque, never a
    // record in its own right. Do not descend into its content.
    Emitter,
}

struct Timestamp;
impl<'de> DeserializeSeed<'de> for Timestamp {
    type Value = bool;
    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<bool, D::Error> {
        de.deserialize_any(self)
    }
}

impl Visitor<'_> for Timestamp {
    type Value = bool;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("timestamp string or integer")
    }
    fn visit_str<E>(self, text: &str) -> Result<bool, E> {
        Ok(!text.trim().is_empty())
    }
    fn visit_u64<E>(self, _: u64) -> Result<bool, E> {
        Ok(true)
    }
    fn visit_unit<E>(self) -> Result<bool, E> {
        Ok(false)
    }
}

pub(crate) fn valid_version(version: &str) -> bool {
    version.len() <= 64
        && (2..=4).contains(&version.split('.').count())
        && version
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

/// The event emitter is not a software identifier. Only explicit role
/// spellings are allowed here, and only in the overloaded "source" field.
fn event_role(value: &str) -> bool {
    ["user", "assistant", "model", "tool", "system"]
        .iter()
        .any(|role| value.eq_ignore_ascii_case(role))
}

impl Shape {
    fn origin(&mut self, field: &str, value: &str, source: Source) {
        let emitter = field == "source";
        if emitter && event_role(value) {
            self.role_source = true;
            self.known = true;
            return;
        }
        let value = value.to_ascii_lowercase();
        let claimed = match value.as_str() {
            "antigravity_app" | "antigravity app" | "google antigravity app" | "antigravity" => {
                Source::AntigravityApp
            }
            "antigravity_ide"
            | "antigravity ide"
            | "google antigravity ide"
            | "antigravity-ide" => Source::AntigravityIde,
            _ => {
                // An unknown emitter is not evidence of either client. Never
                // salvage meters from that row, or suppress a conflicting
                // client declaration elsewhere in the snapshot.
                if !emitter
                    || ["antigravity", "codex", "kimi", "claude", "gemini"]
                        .iter()
                        .any(|&name| value.contains(name))
                {
                    self.mismatch = true;
                } else {
                    self.unknown_source = true;
                }
                return;
            }
        };
        self.client = true;
        self.mismatch |= claimed != source;
    }
}

/// Only descend into payload, response or payload.response and named
/// meters. Never materialize messages, tools, candidates or arbitrary trees.
struct Project<'a> {
    layer: Layer,
    source: Source,
    version: &'a mut Option<String>,
    shape: &'a mut Shape,
    claims_only: bool,
    mode: Mode,
}

impl<'de> DeserializeSeed<'de> for Project<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        if self.claims_only {
            de.deserialize_any(self)
        } else {
            de.deserialize_map(self)
        }
    }
}

impl<'de> Visitor<'de> for Project<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object")
    }

    // The strict pass has already rejected this row. While looking only
    // for explicit conflicts, skip wrong-shaped payloads and responses so
    // that their position cannot shadow subsequent declarations.
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E>(self, value: &str) -> Result<(), E> {
        if self.layer == Layer::Emitter {
            self.shape.origin("source", value, self.source);
        }
        Ok(())
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(())
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        if self.layer == Layer::Emitter {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            // The history reader projects generation time separately at the
            // exact meter location. Malformed optional timing must not erase
            // independently valid token observations or hide client claims.
            if matches!(self.mode, Mode::History)
                && self.layer != Layer::Meter
                && matches!(
                    key.as_str(),
                    "durationMs"
                        | "duration_ms"
                        | "generationDurationMs"
                        | "generation_duration_ms"
                )
            {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            if !self.claims_only && !seen.insert(key.clone()) {
                return Err(serde::de::Error::custom("duplicate field"));
            }
            if self.layer == Layer::Meter
                && !matches!(
                    key.as_str(),
                    "client" | "source" | "clientVersion" | "client_version"
                )
            {
                if self.claims_only {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
                let flag = match key.as_str() {
                    "input_tokens" | "inputTokens" | "inputTokenCount" | "promptTokenCount"
                    | "prompt_token_count" | "totalInput" | "newInput" => &mut self.shape.input,
                    "output_tokens"
                    | "outputTokens"
                    | "outputTokenCount"
                    | "candidatesTokenCount"
                    | "candidates_token_count"
                    | "output" => &mut self.shape.output,
                    "total_tokens" | "totalTokens" | "totalTokenCount" | "total_token_count" => {
                        &mut self.shape.total
                    }
                    "cachedContentTokenCount"
                    | "cached_content_token_count"
                    | "cached_input_tokens"
                    | "cache_read_input_tokens"
                    | "cacheRead" => &mut self.shape.cache_read,
                    "cache_creation_input_tokens" | "cache_write_input_tokens" | "cacheWrite" => {
                        &mut self.shape.cache_write
                    }
                    "thoughtsTokenCount" | "thoughts_token_count" => &mut self.shape.thoughts,
                    _ => {
                        map.next_value::<IgnoredAny>()?;
                        continue;
                    }
                };
                *flag |= map.next_value::<Option<u64>>()?.is_some();
                continue;
            }
            match key.as_str() {
                "payload" if self.layer == Layer::Record => {
                    map.next_value_seed(Project {
                        layer: Layer::Payload,
                        version: &mut *self.version,
                        shape: &mut *self.shape,
                        ..self
                    })?;
                }
                "response" if matches!(self.layer, Layer::Record | Layer::Payload) => {
                    map.next_value_seed(Project {
                        layer: Layer::Response,
                        version: &mut *self.version,
                        shape: &mut *self.shape,
                        ..self
                    })?;
                }
                "clientVersion" | "client_version" => {
                    let claim = map.next_value::<String>().inspect_err(|_| {
                        self.shape.mismatch = true;
                    })?;
                    self.shape.client_version = true;
                    self.shape.mismatch |= !valid_version(&claim)
                        || self.version.as_ref().is_some_and(|v| v != &claim);
                    if !self.shape.mismatch && self.version.is_none() {
                        *self.version = Some(claim);
                    }
                }
                "source" if self.claims_only => {
                    map.next_value_seed(Project {
                        layer: Layer::Emitter,
                        version: &mut *self.version,
                        shape: &mut *self.shape,
                        ..self
                    })?;
                }
                "source" | "client" => {
                    let value = map.next_value::<String>().inspect_err(|_| {
                        self.shape.mismatch |= key == "client";
                    })?;
                    self.shape.origin(&key, &value, self.source);
                }
                "usage" | "usageMetadata" | "usage_metadata" | "tokenUsage" | "token_usage"
                | "totalUsage" | "total_usage" | "cumulativeUsage" | "cumulative_usage" => {
                    self.shape.container = true;
                    self.shape.usage_metadata |=
                        matches!(key.as_str(), "usageMetadata" | "usage_metadata");
                    self.shape.cumulative |= matches!(
                        key.as_str(),
                        "totalUsage" | "total_usage" | "cumulativeUsage" | "cumulative_usage"
                    );
                    map.next_value_seed(Project {
                        layer: Layer::Meter,
                        version: &mut *self.version,
                        shape: &mut *self.shape,
                        ..self
                    })?;
                }
                _ if self.claims_only => {
                    map.next_value::<IgnoredAny>()?;
                }
                "durationMs" | "duration_ms" | "generationDurationMs" => {
                    self.shape.duration |= map.next_value::<Option<u64>>()?.is_some();
                    self.shape.known |= self.shape.duration;
                }
                "timestamp" | "time" | "timestampMs" | "timestamp_ms" => {
                    self.shape.timestamp |= map.next_value_seed(Timestamp)?;
                    self.shape.known |= self.shape.timestamp;
                }
                _ => {
                    let flag = match key.as_str() {
                        "type" | "kind" => &mut self.shape.known,
                        "conversationId" | "conversation_id" | "sessionId" | "session_id" => {
                            &mut self.shape.session
                        }
                        "responseId" | "response_id" | "invocationId" | "invocation_id" => {
                            &mut self.shape.response
                        }
                        "parentConversationId"
                        | "rootConversationId"
                        | "parent_conversation_id"
                        | "root_conversation_id" => &mut self.shape.parent,
                        "model" | "modelName" | "model_name" | "modelVersion" | "model_version" => {
                            &mut self.shape.model
                        }
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                            continue;
                        }
                    };
                    let present = map
                        .next_value::<Option<String>>()?
                        .is_some_and(|s| !s.trim().is_empty());
                    *flag |= present;
                    self.shape.known |= present;
                }
            }
        }
        Ok(())
    }
}

/// Inspect a single snapshot already selected by a trusted native caller.
/// None means no externally known version. Explicit declarations must still
/// be valid and agree across the whole snapshot. No version is released.
pub fn inspect_bytes(source: Source, bytes: &[u8], version: Option<&str>) -> Result<Report, Error> {
    if !matches!(source, Source::AntigravityApp | Source::AntigravityIde)
        || version.is_some_and(|v| !valid_version(v))
    {
        return Err(Error::InvalidSelection);
    }
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    let mut version = version.map(str::to_owned);
    let mut report = Report::default();
    for raw in bytes.split_inclusive(|byte| *byte == b'\n') {
        let complete = raw.strip_suffix(b"\n");
        let line = complete.map_or(raw, |body| body.strip_suffix(b"\r").unwrap_or(body));
        if line.len() > MAX_LINE_BYTES || report.lines >= MAX_LINES {
            return Err(Error::TooLarge);
        }
        if complete.is_none() {
            report.partial_tail = true;
            break;
        }
        inspect_line(source, line, &mut version, &mut report, Mode::Sample)?;
    }
    Ok(report)
}

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Sample,
    History,
}

/// Shared declaration and privacy checks for an already complete record.
/// The streaming caller owns the size bound and keeps the version per file.
pub(crate) fn inspect_line(
    source: Source,
    line: &[u8],
    version: &mut Option<String>,
    report: &mut Report,
    mode: Mode,
) -> Result<(), Error> {
    report.lines += 1;
    let mut shape = Shape::default();
    let Ok(text) = std::str::from_utf8(line) else {
        report.invalid += 1;
        return Ok(());
    };
    let mut decode = |shape: &mut Shape, claims_only| {
        let mut de = serde_json::Deserializer::from_str(text);
        Project {
            source,
            version,
            shape,
            layer: Layer::Record,
            claims_only,
            mode,
        }
        .deserialize(&mut de)
        .and_then(|()| de.end())
    };
    let valid = decode(&mut shape, false).is_ok();
    // Check declarations independently of wrong-shaped fields. A valid
    // JSON envelope whose claims cannot be inspected cannot establish
    // client attribution. Broken JSON still counts as an invalid line.
    let unchecked = !valid
        && !shape.mismatch
        && decode(&mut shape, true).is_err()
        && serde_json::from_str::<IgnoredAny>(text).is_ok();
    if shape.mismatch || unchecked {
        return Err(Error::MismatchedClient);
    }
    if !valid {
        report.invalid += 1;
    } else {
        report.include(shape);
    }
    Ok(())
}

fn select<'a>(source: Source, path: &'a Path, version: &str) -> Result<&'a Path, Error> {
    let client = match source {
        Source::AntigravityApp => "antigravity",
        Source::AntigravityIde => "antigravity-ide",
        _ => return Err(Error::InvalidSelection),
    };
    if !valid_version(version) {
        return Err(Error::InvalidSelection);
    }
    let rel = path
        .strip_prefix("/")
        .map_err(|_| Error::InvalidSelection)?;
    let mut parts = rel.components().rev();
    for expected in ["transcript.jsonl", "logs", ".system_generated"] {
        if parts.next() != Some(Component::Normal(expected.as_ref())) {
            return Err(Error::InvalidSelection);
        }
    }
    let Some(Component::Normal(id)) = parts.next() else {
        return Err(Error::InvalidSelection);
    };
    let id = id.to_str().ok_or(Error::InvalidSelection)?;
    if !crate::kimi::valid_identifier(id)
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        || ["auth", "config", "credentials", "keys", "secrets", "tokens"]
            .iter()
            .any(|s| id.eq_ignore_ascii_case(s))
        || parts.next() != Some(Component::Normal("brain".as_ref()))
        || parts.next() != Some(Component::Normal(client.as_ref()))
        || !parts.all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(Error::InvalidSelection);
    }
    Ok(rel)
}

fn unchanged(before: &Metadata, file: &File) -> Result<(), Error> {
    let now = file.metadata().map_err(|_| Error::Changed)?;
    if now.nlink() != 1
        || now.dev() != before.dev()
        || now.ino() != before.ino()
        || now.len() != before.len()
        || now.mtime() != before.mtime()
        || now.mtime_nsec() != before.mtime_nsec()
        || now.ctime() != before.ctime()
        || now.ctime_nsec() != before.ctime_nsec()
    {
        return Err(Error::Changed);
    }
    Ok(())
}

/// Inspect one absolute, explicitly authorized App or IDE test transcript.
/// Accept only numeric dotted versions, an exact client directory and the
/// documented transcript suffix. No CLI, fallback search or inferred version.
/// At most 2 MiB per pass, 256 KiB per line and 512 records including a tail.
/// Pin the first handle through a second independent read and path recheck.
pub fn inspect(source: Source, path: &Path, version: &str) -> Result<Report, Error> {
    let relative = select(source, path, version)?;
    let open = || open_file(Path::new("/"), relative, Selection::Jsonl);
    let mut first = open().map_err(|_| Error::Unavailable)?;
    let before = first.metadata().map_err(|_| Error::Unavailable)?;
    if before.len() > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    let mut bytes = vec![0; before.len() as usize];
    first.read_exact(&mut bytes).map_err(|_| Error::Changed)?;
    unchanged(&before, &first)?;
    let report = inspect_bytes(source, &bytes, Some(version))?;
    let mut second = open().map_err(|_| Error::Changed)?;
    unchanged(&before, &second)?;
    let mut block = [0; 16 * 1024];
    for expected in bytes.chunks(block.len()) {
        let got = &mut block[..expected.len()];
        second.read_exact(got).map_err(|_| Error::Changed)?;
        if got != expected {
            return Err(Error::Changed);
        }
    }
    unchanged(&before, &first)?;
    unchanged(&before, &open().map_err(|_| Error::Changed)?)?;
    Ok(report)
}
