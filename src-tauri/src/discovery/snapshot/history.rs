//! A foreground pass over every discoverable log, with a fixed byte horizon
//! per file. No ledger, tempfile, profile, cursor, log body or pathname output.
use super::{
    Area, Candidate, Client, Counter, Coverage, Day, Directory, Error, Failure, Measure, Snapshot,
    Source, check, enumerate_filtered, open_generation, unchanged, usage_snapshot,
};
use crate::antigravity_history as ag;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, Metadata},
    io::{self, BufRead, BufReader, Read},
    path::Path,
    sync::atomic::AtomicBool,
    time::{SystemTime, UNIX_EPOCH},
};

// One huge message cannot force allocation proportional to the log. Skip only
// that line and count the gap. No cap on the number or total size of files.
const MAX_EVENT: usize = 16 * 1024 * 1024;
const BLOCK: usize = 64 * 1024;

#[derive(Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct HistoryCoverage {
    pub archive_files: usize,
    pub agent_files: usize,
    pub fork_files: usize,
    pub oversize_lines: u32,
    pub bytes: String,
    pub scanned: usize,
    pub held_rows: u32,
    pub with_usage: u32,
    pub native_keys: u32,
    pub agent_keys: u32,
    pub fork_keys: u32,
    pub inherited: u32,
    pub breakdown: Vec<crate::usage_breakdown::Bucket>,
    pub events: Vec<crate::usage_breakdown::RequestEvent>,
    pub errors: Vec<crate::history_errors::ErrorBucket>,
}

enum Sweep {
    Standard(usage_snapshot::History),
    Antigravity(ag::History),
}
enum Pending {
    Standard(Box<usage_snapshot::Stage>),
    Antigravity(ag::Stage),
}
impl Sweep {
    fn stage(&self, item: &Candidate) -> Result<Pending, Error> {
        match self {
            Self::Standard(h) => {
                let ctx = if item.area == Area::Kimi {
                    let name = |n| {
                        item.relative
                            .ancestors()
                            .nth(n)
                            .and_then(Path::file_name)
                            .and_then(|s| s.to_str())
                            .ok_or(Error::Invalid)
                    };
                    Some((name(4)?, name(3)?, name(1)?))
                } else {
                    None
                };
                Ok(Pending::Standard(Box::new(h.full_stage(ctx))))
            }
            Self::Antigravity(h) => {
                // Only the fixed brain/<conversation>/.system_generated/logs/transcript.jsonl layout.
                let key = item
                    .relative
                    .ancestors()
                    .nth(3)
                    .and_then(Path::file_name)
                    .and_then(|s| s.to_str())
                    .ok_or(Error::Invalid)?;
                Ok(Pending::Antigravity(h.stage_for(key)))
            }
        }
    }
    fn commit(&mut self, pending: Pending) -> Result<(), Error> {
        match (self, pending) {
            (Self::Standard(h), Pending::Standard(p)) => h.commit(*p),
            (Self::Antigravity(h), Pending::Antigravity(p)) => h.commit(p),
            _ => return Err(Error::Invalid),
        }
        Ok(())
    }
    fn finish(self, result: &mut Snapshot, history: &mut HistoryCoverage) {
        let c = &mut result.coverage;
        match self {
            Self::Standard(h) => {
                let r = h.finish();
                c.read = r.files as usize;
                c.held += r.held_contexts as usize;
                c.lines = r.lines;
                c.invalid = r.invalid;
                c.primary = r.primary_rows;
                c.unique = r.eligible_keys;
                c.repeated = r.repeated_rows;
                c.conflicts = r.excluded_keys;
                c.unkeyed = r.missing_key;
                c.secondary = r.other_meter_rows;
                history.agent_files = r.extended.agent_files;
                history.fork_files = r.extended.fork_files;
                history.agent_keys = r.extended.agent_keys;
                history.fork_keys = r.extended.fork_keys;
                history.held_rows = r.extended.held_rows;
                history.inherited = r.extended.inherited;
                c.counters = r.counter_rows;
                history.with_usage = r.with_usage;
                history.errors = r.errors.rows();
                (history.breakdown, history.events) = r.breakdown.into_parts();
                project(result, &r.fields, r.days);
            }
            Self::Antigravity(h) => {
                let r = h.finish();
                c.read = r.files as usize;
                c.mismatch += r.rejected_files as usize;
                c.lines = r.lines;
                c.invalid = r.invalid;
                c.primary = r.primary_rows;
                c.unique = r.eligible_keys;
                c.repeated = r.repeated_rows;
                c.conflicts = r.excluded_keys;
                c.unkeyed = r.missing_key;
                c.counters = r.counter_rows;
                c.role_rows = r.role_source;
                c.unknown_source = r.unknown_source;
                c.response_rows = r.with_response;
                c.model_rows = r.with_model;
                history.held_rows = r.held_rows;
                history.with_usage = r.with_usage;
                history.errors = r.errors.rows();
                (history.breakdown, history.events) = r.breakdown.into_parts();
                history.native_keys = r.native_keys;
                project(result, &r.fields, r.days);
            }
        }
    }
}
fn project(result: &mut Snapshot, fields: &[Counter; 5], days: BTreeMap<String, Counter>) {
    result.fields = fields.iter().map(Measure::from).collect();
    result.days = days
        .into_iter()
        .map(|(date, output)| Day {
            date,
            output: (&output).into(),
        })
        .collect();
}
impl Pending {
    fn push(&mut self, line: Option<&[u8]>) {
        match (self, line) {
            (Self::Standard(p), Some(b)) => p.push(b),
            (Self::Antigravity(p), Some(b)) => p.push(b),
            (Self::Standard(p), None) => p.invalid(),
            (Self::Antigravity(p), None) => p.invalid(),
        }
    }
    fn rejected(&self) -> bool {
        match self {
            Self::Standard(p) => p.held(),
            Self::Antigravity(p) => p.rejected(),
        }
    }
}

fn unavailable(_: io::Error) -> Error {
    Error::Unavailable
}

#[derive(Default)]
struct FileStats {
    tail: bool,
    oversize: u32,
    bytes: u64,
    digest: Sha256,
}

// Don't buffer past a Codex header: an ineligible session ends at that LF.
fn primary_header(
    file: &mut File,
    horizon: u64,
    cancel: &AtomicBool,
    stats: &mut FileStats,
    max_event: usize,
) -> Result<Option<Vec<u8>>, Error> {
    let mut header = Vec::new();
    let mut byte = [0u8; 1];
    while stats.bytes < horizon {
        if header.len().is_multiple_of(4096) {
            check(cancel)?;
        }
        file.read_exact(&mut byte).map_err(unavailable)?;
        stats.bytes += 1;
        header.push(byte[0]);
        if byte[0] == b'\n' {
            if header.len() - 1 - usize::from(header.ends_with(b"\r\n")) > max_event {
                stats.oversize = 1;
                return Ok(None);
            }
            if !usage_snapshot::known_history_header(&header) {
                return Ok(None);
            }
            stats.digest.update(&header);
            header.pop();
            if header.last() == Some(&b'\r') {
                header.pop();
            }
            return Ok(Some(header));
        }
        if header.len() > max_event + 1 {
            stats.oversize = 1;
            return Ok(None);
        }
    }
    stats.tail = !header.is_empty();
    Ok(None)
}

fn read_lines<R: BufRead>(
    reader: &mut R,
    stage: &mut Pending,
    cancel: &AtomicBool,
    stats: &mut FileStats,
) -> Result<(), Error> {
    let mut line = Vec::with_capacity(4096);
    let mut too_long = false;
    loop {
        check(cancel)?;
        let block = reader.fill_buf().map_err(unavailable)?;
        if block.is_empty() {
            stats.tail = too_long || !line.is_empty();
            return Ok(());
        }
        stats.digest.update(block);
        stats.bytes += block.len() as u64;
        for part in block.split_inclusive(|&b| b == b'\n') {
            check(cancel)?;
            let complete = part.strip_suffix(b"\n");
            let slice = complete.unwrap_or(part);
            if !too_long {
                too_long = line.len() + slice.len() > MAX_EVENT + 1;
                if !too_long {
                    line.extend_from_slice(slice);
                }
            }
            if complete.is_none() {
                continue;
            }
            let event = line.strip_suffix(b"\r").unwrap_or(&line);
            if too_long || event.len() > MAX_EVENT {
                stage.push(None);
                stats.oversize = stats.oversize.saturating_add(1);
            } else {
                stage.push(Some(event));
            }
            if stage.rejected() {
                return Ok(());
            }
            too_long = false;
            line.clear();
        }
        let len = block.len();
        reader.consume(len);
    }
}

fn stable(
    item: &Candidate,
    before: &Metadata,
    stats: &FileStats,
    cancel: &AtomicBool,
) -> Result<bool, Error> {
    let (file, after) = open_generation(item, true)?;
    if unchanged(before, &after) {
        return Ok(true);
    }
    // Pure growth is fine only if the measured prefix is identical on a second
    // read of the same pinned file. Truncation, rewrite and replacement fail.
    if after.len() <= before.len() {
        return Ok(false);
    }
    let mut digest = Sha256::new();
    let mut reader = file.take(item.horizon);
    let mut buf = vec![0; BLOCK];
    while reader.limit() > 0 {
        check(cancel)?;
        let n = reader.read(&mut buf).map_err(unavailable)?;
        if n == 0 {
            return Ok(false);
        }
        digest.update(&buf[..n]);
    }
    let (_, last) = open_generation(item, true)?;
    Ok(unchanged(&after, &last) && digest.finalize() == stats.digest.clone().finalize())
}

fn load(
    item: &Candidate,
    stage: &mut Pending,
    stats: &mut FileStats,
    cancel: &AtomicBool,
) -> Result<bool, Error> {
    let (mut file, meta) = open_generation(item, true)?;
    if item.area.source() == Source::Codex {
        let Some(header) = primary_header(&mut file, item.horizon, cancel, stats, MAX_EVENT)?
        else {
            return Ok(false);
        };
        stage.push(Some(&header));
    }
    let mut reader = BufReader::with_capacity(BLOCK, file.take(item.horizon - stats.bytes));
    read_lines(&mut reader, stage, cancel, stats)?;
    if !stage.rejected() && (stats.bytes != item.horizon || !stable(item, &meta, stats, cancel)?) {
        return Err(Error::Unavailable);
    }
    Ok(true)
}

/// All clients use a fixed native layout. The caller cannot supply a file
/// pattern, arbitrary path, line count, sorting bias or date filter via IPC.
pub fn read_history(home: &Path, client: Client, cancel: &AtomicBool) -> Result<Snapshot, Error> {
    check(cancel)?;
    if !home.is_absolute() {
        return Err(Error::Invalid);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?;
    let mut result = Snapshot {
        source: client,
        as_of_ms: now.as_millis() as u64,
        coverage: Coverage::default(),
        fields: vec![],
        days: vec![],
        history: None,
    };
    let (root, source, areas) = client.settings();
    let root = home.join(root);
    let mut sweep = if source.is_antigravity() {
        Sweep::Antigravity(ag::History::new(source))
    } else {
        Sweep::Standard(usage_snapshot::History::new(source).map_err(|_| Error::Invalid)?)
    };
    let mut history = HistoryCoverage::default();
    let c = &mut result.coverage;
    let mut files = vec![];
    for &area in areas {
        check(cancel)?;
        match enumerate_filtered(&root, area, &mut files, usize::MAX, Some((None, cancel))) {
            Directory::Read { issues, .. } => c.problems += issues.len(),
            Directory::Unavailable(Failure::NotFound) => c.missing += 1,
            _ => c.problems += 1,
        }
    }
    c.candidates = files.len();
    let mut bytes = 0u128;
    let mut oversized_headers = 0u32;
    for item in &files {
        check(cancel)?;
        history.scanned += 1;
        if item.horizon == 0 {
            c.held += 1;
            continue;
        }
        let mut stage = sweep.stage(item)?;
        let mut stats = FileStats::default();
        let accepted = load(item, &mut stage, &mut stats, cancel);
        bytes += u128::from(stats.bytes);
        match accepted {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => {
                c.changed += 1;
                continue;
            }
            Ok(false) => {
                c.held += 1;
                c.partial = c.partial.saturating_add(u32::from(stats.tail));
                oversized_headers = oversized_headers.saturating_add(stats.oversize);
                continue;
            }
            Ok(true) => {}
        }
        check(cancel)?;
        if !stage.rejected() {
            if item.area == Area::AntigravityApp
                && let Pending::Antigravity(app) = &mut stage
            {
                app.attach_timing(home, cancel);
                check(cancel)?;
            }
            history.archive_files += usize::from(item.area == Area::Archive);
            history.oversize_lines = history.oversize_lines.saturating_add(stats.oversize);
            c.partial = c.partial.saturating_add(u32::from(stats.tail));
        }
        sweep.commit(stage)?;
    }
    check(cancel)?;
    history.bytes = bytes.to_string();
    sweep.finish(&mut result, &mut history);
    history.oversize_lines = history.oversize_lines.saturating_add(oversized_headers);
    result.coverage.invalid = result.coverage.invalid.saturating_add(oversized_headers);
    result.coverage.lines = result.coverage.lines.saturating_add(oversized_headers);
    result.history = Some(history);
    check(cancel)?;
    Ok(result)
}

#[cfg(test)]
#[test]
fn header_ceiling_excludes_the_terminator_and_reports_truncation() {
    let home = super::tests::Fixture::new();
    let line = r#"{"type":"session_meta","payload":{"id":"x","source":"vscode"}}"#;
    for (ending, accepted, tail, over) in [
        ("\n", true, false, 0),
        ("\r\n", true, false, 0),
        (" \n", false, false, 1),
        ("   \n", false, false, 1),
        ("", false, true, 0),
    ] {
        let data = format!("{line}{ending}");
        let path = home.file("log.jsonl", &data);
        let mut file = File::open(path).unwrap();
        let mut stats = FileStats::default();
        let first = primary_header(
            &mut file,
            data.len() as u64,
            &AtomicBool::new(false),
            &mut stats,
            line.len(),
        )
        .unwrap();
        assert_eq!(
            (first.is_some(), stats.tail, stats.oversize),
            (accepted, tail, over)
        );
    }
}

#[cfg(test)]
#[test]
fn growing_file_must_preserve_every_byte_up_to_the_original_horizon() {
    use super::{generation_key, tests::Fixture};
    use std::io::{Seek, Write};
    let home = Fixture::new();
    let prefix = "{\"type\":\"note\"}\n";
    let path = home.file(
        ".kimi-code/sessions/wm_test/session_main/agents/main/wire.jsonl",
        prefix,
    );
    let mut writer = File::options().write(true).open(&path).unwrap();
    let before = writer.metadata().unwrap();
    let candidate = Candidate {
        area: Area::Kimi,
        relative: path.strip_prefix("/").unwrap().to_owned(),
        horizon: before.len(),
        stream: generation_key(&before),
    };
    let mut stats = FileStats::default();
    stats.digest.update(prefix.as_bytes());
    let cancel = AtomicBool::new(false);
    writer.seek(io::SeekFrom::End(0)).unwrap();
    writer.write_all(prefix.as_bytes()).unwrap();
    assert!(stable(&candidate, &before, &stats, &cancel).unwrap());
    let history = usage_snapshot::History::new(Source::Kimi).unwrap();
    let mut pending = Pending::Standard(Box::new(history.stage()));
    let mut bytes = FileStats::default();
    assert!(load(&candidate, &mut pending, &mut bytes, &cancel).unwrap());
    assert_eq!(bytes.bytes, before.len());
    writer.rewind().unwrap();
    writer.write_all(b"[").unwrap();
    assert!(!stable(&candidate, &before, &stats, &cancel).unwrap());
    writer.set_len(0).unwrap();
    assert_eq!(
        stable(&candidate, &before, &stats, &cancel),
        Err(Error::Unavailable)
    );
}
