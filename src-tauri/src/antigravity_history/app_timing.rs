//! Optional generation timing from an App conversation. This is never a
//! second source of usage. Only enrich steps accepted from the transcript.
//! The database schema is client-private: verify the two independent clocks,
//! step references and copies of the meter before trusting a duration.
use super::{Group, Key, Source, Stage, Tool, agree, identity_digest, valid_identifier};
use crate::discovery::timing_db::{Projected, project_timing};
use rusqlite::Connection;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const BILLION: u64 = 1_000_000_000;
const MILLI: u64 = 1_000_000;
// Keep the projection within the memory connection's SQLITE_LIMIT_LENGTH.
const MAX_BLOB: i64 = 16 << 20;

#[derive(Clone, Copy, Default)]
enum Field<'a> {
    #[default]
    Absent,
    Int(u64),
    Bytes(&'a [u8]),
}
impl<'a> Field<'a> {
    fn int(self) -> Option<u64> {
        match self {
            Self::Int(v) => Some(v),
            _ => None,
        }
    }
    fn zero_default(self) -> Option<u64> {
        match self {
            Self::Absent => Some(0),
            _ => self.int(),
        }
    }
    fn bytes(self) -> Option<&'a [u8]> {
        match self {
            Self::Bytes(v) => Some(v),
            _ => None,
        }
    }
    fn ns(self) -> Option<u64> {
        let [seconds, nanos] = fields(self.bytes()?, [1, 2])?;
        let nanos = nanos.zero_default()?;
        if nanos >= BILLION {
            return None;
        }
        seconds
            .zero_default()?
            .checked_mul(BILLION)?
            .checked_add(nanos)
    }
}

fn varint(buf: &mut &[u8]) -> Option<u64> {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, tail) = buf.split_first()?;
        *buf = tail;
        if shift == 63 && byte > 1 {
            return None;
        }
        n |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return (byte != 0 || shift == 0).then_some(n);
        }
    }
    None
}

// Project only singular protobuf fields of known messages, skipping repeated
// and unknown fields without decoding text, tools, prompts or completions.
fn fields<const N: usize>(mut buf: &[u8], wanted: [u32; N]) -> Option<[Field<'_>; N]> {
    let mut result = [Field::Absent; N];
    let mut budget = 65_536u32;
    while !buf.is_empty() {
        budget = budget.checked_sub(1)?;
        let tag = u32::try_from(varint(&mut buf)?).ok()?;
        let key = tag >> 3;
        if key == 0 {
            return None;
        }
        let index = wanted.iter().position(|n| *n == key);
        let value = match tag & 7 {
            0 => Field::Int(varint(&mut buf)?),
            2 => {
                let size = usize::try_from(varint(&mut buf)?).ok()?;
                let (v, rest) = buf.split_at_checked(size)?;
                buf = rest;
                Field::Bytes(v)
            }
            kind @ (1 | 5) if index.is_none() => {
                buf = buf.get(if kind == 1 { 8.. } else { 4.. })?;
                continue;
            }
            _ => return None,
        };
        if let Some(i) = index {
            if !matches!(result[i], Field::Absent) {
                return None;
            }
            result[i] = value;
        }
    }
    Some(result)
}

struct Step<'a> {
    index: u64,
    meter: &'a [u8],
    code: u64,
    start: u64,
    first: u64,
    end: u64,
}

fn step<'a>(
    metadata: &'a [u8],
    conversation: &str,
    trajectory: &str,
    idx: u64,
    group: &Group,
) -> Option<Step<'a>> {
    let [start, first, end, finished, meter, link, written, request] =
        fields(metadata, [1, 6, 7, 8, 9, 20, 32, 35])?;
    let [owner, step, generation, cascade] = fields(link.bytes()?, [1, 2, 3, 4])?;
    if owner.bytes()? != trajectory.as_bytes()
        || cascade.bytes()? != conversation.as_bytes()
        || step.zero_default()? != idx
    {
        return None;
    }
    let meter = meter.bytes()?;
    let [code, input, output, cache, req, req2, req3] = fields(meter, [1, 2, 3, 5, 7, 11, 12])?;
    let request = request.bytes()?;
    if request.is_empty()
        || request.len() > 256
        || req.bytes()? != request
        || req2.bytes()? != request
        || req3.bytes()? != request
        || group.values?
            != [
                Some(input.int()?),
                Some(cache.zero_default()?),
                Some(output.int()?),
                None,
                None,
            ]
    {
        return None;
    }
    let start = start.ns()?;
    let first = first.ns()?;
    let end = end.ns()?;
    let at = u64::try_from(group.instant?.timestamp_nanos_opt()?).ok()?;
    // App transcripts truncate the start instant to whole seconds.
    if at != start && at != start / BILLION * BILLION {
        return None;
    }
    if first < start || end <= first || finished.ns()? != end || written.ns()? != end {
        return None;
    }
    Some(Step {
        index: generation.zero_default()?,
        meter,
        code: code.int()?,
        start,
        first,
        end,
    })
}

pub(crate) type Timings = std::sync::Arc<Projected<Vec<(Key, Timing)>>>;

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Timing {
    stream: u64,
    first: u64,
}

fn timing(data: &[u8], step: &Step<'_>, model: &str) -> Option<Timing> {
    let [generation, output, error] = fields(data, [1, 2, 5])?;
    if output.bytes()?.is_empty() || !matches!(error, Field::Absent) {
        return None;
    }
    let [code, meter, first, stream, base] = fields(generation.bytes()?, [3, 4, 11, 12, 19])?;
    if meter.bytes()? != step.meter || code.int()? != step.code {
        return None;
    }
    let base = std::str::from_utf8(base.bytes()?).ok()?;
    if base != model
        && !(base.starts_with("gemini-4-")
            && matches!(
                model.strip_prefix(base),
                Some("-low" | "-medium" | "-high" | "-xhigh")
            ))
    {
        return None;
    }
    let first = first.ns()?;
    let stream = stream.ns()?;
    // The step clock includes a little local dispatch overhead. Both the
    // start-to-first and first-to-end windows must corroborate the reported
    // durations. Never derive a duration from neighbouring steps.
    if stream == 0
        || stream > 86_400 * BILLION
        || first > 86_400 * BILLION
        || (step.first - step.start).abs_diff(first) > 5 * MILLI
        || (step.end - step.first).abs_diff(stream) > 5 * MILLI
    {
        return None;
    }
    Some(Timing {
        first: first / MILLI,
        stream: stream / MILLI,
    })
}

fn load(
    db: &Connection,
    stage: &Stage,
    session: &str,
    stop: &AtomicBool,
) -> Option<Vec<(Key, Timing)>> {
    // Accept ordinary tables only. No views or user-provided SQL.
    let count: u32 = db
        .query_row(
            "SELECT count(*) FROM main.sqlite_schema WHERE type='table' AND name IN
        ('trajectory_meta','steps','gen_metadata') AND upper(sql) LIKE 'CREATE TABLE %'",
            [],
            |r| r.get(0),
        )
        .ok()?;
    if count != 3 {
        return None;
    }
    let (trajectory, cascade): (String, String) = db
        .query_row(
            "SELECT trajectory_id,cascade_id FROM main.trajectory_meta WHERE
         (SELECT count(*) FROM main.trajectory_meta)=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    if cascade != session || !valid_identifier(&trajectory) {
        return None;
    }
    // SQLite can check a BLOB's length without materializing it. Project a
    // NULL in place of an oversized value, retaining the row for duplicate
    // index checks and preserving valid timings elsewhere in the session.
    let mut generations = db
        .prepare(
            "SELECT CASE WHEN typeof(data)='blob' THEN
               CASE WHEN length(data)<=?2 THEN data END END
             FROM main.gen_metadata WHERE idx=?1 LIMIT 2",
        )
        .ok()?;
    let mut steps = db
        .prepare(
            "SELECT idx, CASE WHEN typeof(metadata)='blob' THEN
               CASE WHEN length(metadata)<=?1 THEN metadata END END
             FROM main.steps WHERE step_type=15 AND status=3",
        )
        .ok()?;
    let mut rows = steps.query([MAX_BLOB]).ok()?;
    let mut seen = BTreeSet::new();
    let mut links = BTreeMap::new();
    while let Some(row) = rows.next().ok()? {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let idx: u64 = row.get(0).ok()?;
        let key = identity_digest(Tool::AntigravityApp, &[session, &idx.to_string()]);
        let Some(group) = stage.steps.groups.get(&key).filter(|g| !g.excluded) else {
            continue;
        };
        if !seen.insert(key) {
            return None;
        }
        let Some(model) = group.public_model.as_deref() else {
            continue;
        };
        let Some(step) = row
            .get_ref(1)
            .ok()?
            .as_blob()
            .ok()
            .and_then(|data| step(data, session, &trajectory, idx, group))
        else {
            continue;
        };
        // One generation cannot time two distinct steps.
        if let Some(slot) = links.get_mut(&step.index) {
            *slot = None;
            continue;
        }
        let mut matches = generations
            .query(rusqlite::params![step.index, MAX_BLOB])
            .ok()?;
        let reading = matches
            .next()
            .ok()?
            .and_then(|r| timing(r.get_ref(0).ok()?.as_blob().ok()?, &step, model));
        if matches.next().ok()?.is_some() {
            return None;
        }
        links.insert(step.index, reading.map(|v| (key, v)));
    }
    Some(links.into_values().flatten().collect())
}

impl Stage {
    fn timing_session(&self) -> Option<&str> {
        if self.rejected
            || self.source != Source::AntigravityApp
            || !self
                .steps
                .groups
                .values()
                .any(|g| !g.excluded && g.public_model.is_some())
        {
            return None;
        }
        self.conversation.as_deref()
    }

    pub(crate) fn attach_timing(
        &mut self,
        home: &Path,
        stop: &AtomicBool,
        prior: Option<&Timings>,
    ) -> Option<Timings> {
        let session = self.timing_session()?;
        let samples = project_timing(home, session, stop, prior, |db| {
            load(db, self, session, stop)
        })?;
        for (key, timing) in &samples.value {
            if let Some(group) = self.steps.groups.get_mut(key) {
                group.native_stream = group.generation_ms.is_none();
                group.ambiguous_timing |= !agree(&mut group.generation_ms, Some(timing.stream));
                group.ambiguous_first |= !agree(&mut group.first_ms, Some(timing.first));
            }
        }
        Some(samples)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{History, Source};

    #[test]
    fn no_database_lookup_for_conflicting_or_unrecognized_steps() {
        let history = History::new(Source::AntigravityApp);
        let mut stage = history.stage_for("00000000-0000-4000-8000-000000000009");
        let line = r#"{"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","step_index":9,"created_at":"2025-01-01T00:00:00Z","input_tokens":19,"cache_read_tokens":90,"output_tokens":600,"model":"gemini-4-neon-xhigh"}"#;
        stage.push(line.as_bytes());
        assert!(stage.timing_session().is_some());
        stage.push(line.replace("600", "601").as_bytes());
        assert!(stage.timing_session().is_none());
        stage.push(
            line.replace(":9,", ":10,")
                .replace("gemini-4-neon-xhigh", "private-model")
                .as_bytes(),
        );
        assert_eq!(stage.steps.groups.len(), 2);
        assert!(stage.timing_session().is_none());
        stage.push(line.replace(":9,", ":11,").as_bytes());
        assert!(stage.timing_session().is_some());
    }
}
