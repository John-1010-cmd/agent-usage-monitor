//! Bounded structural evidence from explicitly selected test recordings.
use crate::{
    json_object::Object,
    kimi::wire_file::{self, Selection},
    monitor::Tool,
};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Read},
    path::Path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    InvalidSelection,
    Unavailable,
    TooLarge,
    Changed,
}

#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub verified_version: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kimi: Option<kimi::Kimi>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kimi_shape: Option<kimi::Shape>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex: Option<codex::Codex>,
    pub lines: u32,
    pub partial_tail: bool,
    pub invalid: u32,
    pub failures: Failures,
    pub terminals: u32,
    pub with_identity: u32,
    pub distinct_step_keys: u32,
    pub stream_durations: u32,
    pub model_hints: u32,
    pub with_model: u32,
    pub input_other: u32,
    pub cache_read: u32,
    pub cache_write: u32,
    pub cache_creation: u32,
    pub output: u32,
    pub count_records: u32,
    pub usage_records: u32,
    pub token_usage_records: u32,
    pub distinct_response_ids: u32,
    pub shared_response_ids: u32,
    pub consistent_totals: u32,
}

#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failures {
    pub oversized: u32,
    pub utf8: u32,
    pub syntax: u32,
    pub incomplete: u32,
    pub shape: u32,
    pub io: u32,
}

use std::collections::BTreeSet;

#[derive(Deserialize)]
struct CodexRecord {
    #[serde(rename = "type")]
    kind: String,
    timestamp: Option<String>,
    payload: Option<Object<Payload>>,
}
mod codex;
#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    thread_id: Option<String>,
    session_id: Option<String>,
    turn_id: Option<String>,
    forked_from_id: Option<String>,
    duration_ms: Option<u64>,
    time_to_first_token_ms: Option<u64>,
    info: Option<Object<codex::Info>>,
    response_id: Option<String>,
    model: Option<String>,
    usage: Option<Object<Meter>>,
    token_usage: Option<Object<Meter>>,
}
#[derive(Deserialize)]
struct Meter {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    reasoning_output_tokens: Option<u64>,
}
impl Meter {
    fn consistent(&self) -> bool {
        let (Some(input), Some(output), Some(total)) =
            (self.input_tokens, self.output_tokens, self.total_tokens)
        else {
            return false;
        };
        input.checked_add(output) == Some(total)
            && self.cached_input_tokens.is_some_and(|n| n <= input)
            && self.reasoning_output_tokens.is_some_and(|n| n <= output)
    }
}
mod comparison;

type Key = [u8; 32];

enum Witness {
    Context {
        node: Key,
        parent: Option<Key>,
    },
    Receipt {
        key: Option<Key>,
        context: Option<Key>,
        turn: Option<Key>,
        model: Option<Key>,
        values: [Option<u64>; 5],
        duration: Option<u64>,
    },
}

#[derive(Default)]
struct ResponseKeys {
    witnesses: Option<Vec<Witness>>,
    usage: BTreeSet<[u8; 32]>,
    token_usage: BTreeSet<[u8; 32]>,
    steps: BTreeSet<[u8; 32]>,
    hints: BTreeSet<[u8; 32]>,
    segment: codex::Segment,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(rename = "type")]
    kind: String,
    model: Option<String>,
    agent_id: Option<String>,
    session_id: Option<String>,
    parent_agent_id: Option<String>,
    time: Option<u64>,
    turn_id: Option<String>,
    message_id: Option<String>,
    uuid: Option<String>,
    usage: Option<Object<Usage>>,
    event: Option<Object<Step>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    #[serde(rename = "type")]
    kind: String,
    uuid: Option<String>,
    turn_id: Option<String>,
    message_id: Option<String>,
    llm_stream_duration_ms: Option<u64>,
    model: Option<String>,
    usage: Option<Object<Usage>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    input_other: Option<u64>,
    input_cache_read: Option<u64>,
    input_cache_write: Option<u64>,
    input_cache_creation: Option<u64>,
    output: Option<u64>,
}
fn present(s: &Option<String>) -> bool {
    s.as_deref().is_some_and(|v| !v.trim().is_empty())
}

mod archive;
mod follow;
mod kimi;
mod tail;
pub use archive::ArchiveSet;
pub use follow::{Follow, FollowReport, FollowSet};

#[derive(Serialize)]
pub struct SetReport<T> {
    pub files: Vec<T>,
    pub comparison: comparison::Comparison,
}

#[derive(Serialize)]
pub struct Snapshot {
    pub meters: Report,
}

fn compare<'a>(files: impl Iterator<Item = &'a mut MeterStream>) -> comparison::Comparison {
    let evidence: Vec<_> = files
        .map(|file| file.keys.witnesses.take().unwrap_or_default())
        .collect();
    comparison::compare(&evidence)
}

impl MeterStream {
    fn tracked() -> Self {
        let mut stream = Self::default();
        stream.keys.witnesses = Some(Vec::new());
        stream
    }
}

pub fn inspect_set(
    tool: Tool,
    paths: &[&Path],
    version: &str,
) -> Result<SetReport<Snapshot>, Error> {
    let mut inputs = tail::Tail::pin_snapshots(tool, paths, version)?;
    let observations = snapshots(tool, &mut inputs, None)?;
    let (files, witnesses): (Vec<_>, Vec<_>) = observations
        .into_iter()
        .map(|(meters, evidence)| (Snapshot { meters }, evidence))
        .unzip();
    Ok(SetReport {
        files,
        comparison: comparison::compare(&witnesses),
    })
}

fn snapshots(
    tool: Tool,
    inputs: &mut [tail::Tail],
    deadline: Option<std::time::Instant>,
) -> Result<Vec<(Report, Vec<Witness>)>, Error> {
    let mut streams: Vec<_> = inputs.iter().map(|_| MeterStream::tracked()).collect();
    let mut points = [0; 4];
    let partial = tail::Tail::snapshots(inputs, deadline, |index, line| {
        points[index] += streams[index].push(tool, line).len();
        if points[index] > follow::MAX_POINTS {
            return Err(Error::TooLarge);
        }
        Ok(())
    })?;
    Ok(streams
        .into_iter()
        .zip(partial)
        .map(|(mut stream, tail)| {
            let evidence = stream.keys.witnesses.take().unwrap_or_default();
            (stream.finish(tail), evidence)
        })
        .collect())
}

#[derive(Default)]
struct MeterStream {
    report: Report,
    keys: ResponseKeys,
}

impl MeterStream {
    fn push(&mut self, tool: Tool, line: &[u8]) -> Vec<follow::Mark> {
        self.report.lines += 1;
        if line.len() > wire_file::MAX_LINE_BYTES {
            self.report.failures.oversized += 1;
        } else if std::str::from_utf8(line).is_err() {
            self.report.failures.utf8 += 1;
        } else {
            use serde_json::error::Category;
            let parsed = match tool {
                Tool::Kimi => Some(self.report.kimi(line, &mut self.keys)),
                Tool::Codex => Some(self.report.codex(line, &mut self.keys)),
                Tool::Claude | Tool::AntigravityApp | Tool::AntigravityIde => None,
            };
            match parsed {
                Some(Ok(marks)) => return marks,
                Some(Err(error)) => match error.classify() {
                    Category::Syntax => self.report.failures.syntax += 1,
                    Category::Eof => self.report.failures.incomplete += 1,
                    Category::Data => {
                        self.report.failures.shape += 1;
                        if tool == Tool::Kimi {
                            self.report.kimi_shape.get_or_insert_default().add(line);
                        }
                    }
                    Category::Io => self.report.failures.io += 1,
                },
                None => {}
            }
        }
        self.report.invalid += 1;
        self.keys.segment = codex::Segment::default();
        vec![follow::Mark {
            kind: follow::Kind::Gap,
            id: None,
            source_ms: None,
            output: None,
        }]
    }

    fn finish(self, partial_tail: bool) -> Report {
        let Self { mut report, keys } = self;
        report.partial_tail = partial_tail;
        if let Some(codex) = report.codex.as_mut() {
            codex.usage_ids = keys.usage.len() as u32;
            codex.token_usage_ids = keys.token_usage.len() as u32;
        }
        if let Some(kimi) = report.kimi.as_mut() {
            kimi.shared_step_keys = keys.steps.intersection(&keys.hints).count() as u32;
        }
        report.distinct_response_ids = keys.usage.union(&keys.token_usage).count() as u32;
        report.shared_response_ids = keys.usage.intersection(&keys.token_usage).count() as u32;
        report
    }
}

fn select(tool: Tool, path: &Path, version: &str) -> Result<Selection, Error> {
    let selection = match tool {
        Tool::Kimi => Selection::Wire,
        Tool::Codex => {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|s| s.strip_prefix("rollout-"))
                .and_then(|s| s.strip_suffix(".jsonl"));
            if name.is_none_or(str::is_empty) {
                return Err(Error::InvalidSelection);
            }
            Selection::Jsonl
        }
        Tool::Claude | Tool::AntigravityApp | Tool::AntigravityIde => {
            return Err(Error::Unsupported);
        }
    };
    if version.is_empty()
        || version.len() > 64
        || !version
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'+' | b'-' | b'_'))
    {
        return Err(Error::InvalidSelection);
    }
    if !path.is_absolute() {
        return Err(Error::InvalidSelection);
    }
    Ok(selection)
}

pub fn inspect(tool: Tool, path: &Path, version: &str) -> Result<Report, Error> {
    let selection = select(tool, path, version)?;
    let root = Path::new("/");
    let relative = path
        .strip_prefix(root)
        .map_err(|_| Error::InvalidSelection)?;
    let file =
        wire_file::unix::open_file(root, relative, selection).map_err(|_| Error::Unavailable)?;
    let metadata = || file.metadata().map_err(|_| Error::Unavailable);
    let before = metadata()?;
    if before.len() > 2 * 1024 * 1024 {
        return Err(Error::TooLarge);
    }
    let mut meters = MeterStream::default();
    let mut partial_tail = false;
    let mut reader = BufReader::new((&file).take(before.len()));
    let mut line = Vec::new();
    loop {
        line.clear();
        let bytes = reader
            .by_ref()
            .take((wire_file::MAX_LINE_BYTES + 2) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| Error::Unavailable)?;
        if bytes == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            if bytes > wire_file::MAX_LINE_BYTES + 1 {
                return Err(Error::TooLarge);
            }
            partial_tail = true;
            break;
        }
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        meters.push(tool, &line);
    }
    let after = metadata()?;
    if reader.into_inner().limit() != 0
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return Err(Error::Changed);
    }
    Ok(meters.finish(partial_tail))
}
