//! Foreground observations. Only the candidate opts in to the private projection cache.
//! Full history and bounded diagnostics use separate scopes. Dates come from events.
mod disk;
mod history;
use super::{Area, Candidate, Directory, MAX_ENTRIES, unix::enumerate_filtered};
use crate::{
    antigravity_inspect,
    kimi::wire_file::{
        Selection,
        unix::{generation_key, open_file},
    },
    sync::{Failure, Source},
    usage_snapshot::{self, Counter},
};
use chrono::{DateTime, Days, NaiveDate, Utc};
pub use history::persisted::CandidateCache;
pub use history::{HistoryCoverage, clear_history_cache, read_history};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs::{File, Metadata},
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const FILE_LIMIT: u64 = usage_snapshot::MAX_BYTES as u64;
const MAX_PROBES: usize = 128;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Client {
    Kimi,
    Codex,
    AntigravityApp,
    AntigravityIde,
}

impl Client {
    fn settings(self) -> (&'static str, Source, &'static [Area]) {
        match self {
            Self::Kimi => (".kimi-code", Source::Kimi, &[Area::Kimi]),
            Self::Codex => (".codex", Source::Codex, &[Area::Sessions, Area::Archive]),
            Self::AntigravityApp => (
                ".gemini/antigravity",
                Source::AntigravityApp,
                &[Area::AntigravityApp],
            ),
            Self::AntigravityIde => (
                ".gemini/antigravity-ide",
                Source::AntigravityIde,
                &[Area::AntigravityIde],
            ),
        }
    }
}

#[derive(Serialize, Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub candidates: usize,
    pub read: usize,
    pub held: usize,
    pub too_large: usize,
    pub changed: usize,
    pub skipped: usize,
    pub mismatch: usize,
    pub missing: usize,
    pub problems: usize,
    pub lines: u32,
    pub invalid: u32,
    pub partial: u32,
    pub primary: u32,
    pub unique: u32,
    pub repeated: u32,
    pub conflicts: u32,
    pub unkeyed: u32,
    pub secondary: u32,
    pub counters: u32,
    pub role_rows: u32,
    pub unknown_source: u32,
    pub response_rows: u32,
    pub model_rows: u32,
}
pub use crate::usage_breakdown::Measure;
#[derive(Serialize, Debug, Clone, Deserialize)]
pub struct Day {
    pub date: String,
    pub output: Measure,
}
#[derive(Serialize, Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub source: Client,
    pub as_of_ms: u64,
    pub coverage: Coverage,
    pub fields: Vec<Measure>,
    pub days: Vec<Day>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryCoverage>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Cancelled,
    Unavailable,
}

#[derive(Serialize, Debug, Default)]
pub struct Overview {
    pub codex: Option<Snapshot>,
    pub antigravity_app: Option<Snapshot>,
    pub kimi: Option<Snapshot>,
}

/// One cancellable batch. Each source owns its horizon, deduplication and
/// availability. Never replace a failed source with a stale partial result.
pub fn read_overview(home: &Path, cancel: &AtomicBool) -> Result<Overview, Error> {
    read_batch(cancel, |client| read_history(home, client, cancel).ok())
}

fn read_batch(
    cancel: &AtomicBool,
    read: impl Fn(Client) -> Option<Snapshot> + Sync,
) -> Result<Overview, Error> {
    check(cancel)?;
    let results = std::thread::scope(|scope| {
        let codex = std::thread::Builder::new().spawn_scoped(scope, || read(Client::Codex));
        let kimi = std::thread::Builder::new().spawn_scoped(scope, || read(Client::Kimi));
        let antigravity_app = read(Client::AntigravityApp);
        let codex = codex.map_or_else(|_| read(Client::Codex), |t| t.join().unwrap_or(None));
        let kimi = kimi.map_or_else(|_| read(Client::Kimi), |t| t.join().unwrap_or(None));
        Overview {
            codex,
            antigravity_app,
            kimi,
        }
    });
    check(cancel)?;
    Ok(results)
}

pub(super) fn past_rollout(name: &OsStr, cutoff: NaiveDate) -> bool {
    name.to_str()
        .and_then(|s| s.strip_prefix("rollout-"))
        .and_then(|s| s.split_once('T'))
        .and_then(|(day, suffix)| (!suffix.is_empty() && day.len() == 10).then_some(day))
        .and_then(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok())
        .is_some_and(|day| day < cutoff)
}

fn open(item: &Candidate) -> Result<(File, Metadata), Error> {
    open_generation(item, false)
}

fn open_generation(item: &Candidate, allow_append: bool) -> Result<(File, Metadata), Error> {
    let selection = if item.area == Area::Kimi {
        Selection::Wire
    } else {
        Selection::Jsonl
    };
    let file =
        open_file(Path::new("/"), &item.relative, selection).map_err(|_| Error::Unavailable)?;
    let meta = file.metadata().map_err(|_| Error::Unavailable)?;
    // SAFETY: geteuid returns the current process identity and takes no arguments.
    if meta.uid() != unsafe { libc::geteuid() }
        || meta.nlink() != 1
        || meta.len() < item.horizon
        || (!allow_append && meta.len() != item.horizon)
        || generation_key(&meta) != item.stream
    {
        return Err(Error::Unavailable);
    }
    Ok((file, meta))
}
pub(super) fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.size() == b.size()
        && a.nlink() == 1
        && b.nlink() == 1
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}

enum Selected {
    Held,
    Oversize,
    Accepted(Vec<u8>),
}

fn read_one(
    item: &Candidate,
    now: SystemTime,
    attempts: &mut usize,
    cancel: &AtomicBool,
) -> Result<Selected, Error> {
    let (mut f, meta) = open(item)?;
    let quiet = if item.area.source() == Source::Codex {
        48 * 3600
    } else {
        120
    };
    if meta
        .modified()
        .ok()
        .and_then(|t| now.duration_since(t).ok())
        .is_none_or(|age| age < Duration::from_secs(quiet))
    {
        return Ok(Selected::Held);
    }
    // All files whose bytes we touch consume a slot, even a rejected header.
    *attempts += 1;
    let mut data = Vec::with_capacity(meta.len() as usize);
    let mut reader = (&mut f).take(meta.len());
    if item.area.source() == Source::Codex {
        // Buffered read_until can prefetch the first messages of a subagent.
        // Read exactly through the first LF before authorizing the remainder.
        let mut byte = [0];
        while data.len() < meta.len() as usize {
            if data.len().is_multiple_of(4096) {
                check(cancel)?;
            }
            reader
                .read_exact(&mut byte)
                .map_err(|_| Error::Unavailable)?;
            data.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
            if data.len() > usage_snapshot::MAX_LINE_BYTES + 1 {
                return Ok(Selected::Oversize);
            }
        }
        if !data.ends_with(b"\n") || !usage_snapshot::codex_primary(&data) {
            return Ok(Selected::Held);
        }
    }
    check(cancel)?;
    reader
        .read_to_end(&mut data)
        .map_err(|_| Error::Unavailable)?;
    if data.len() != meta.len() as usize || !unchanged(&meta, &open(item)?.1) {
        return Err(Error::Unavailable);
    }
    Ok(Selected::Accepted(data))
}

fn check(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Acquire) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

/// The only path argument comes from trusted native code. No path, content,
/// identity or per-event data leaves this function.
pub fn read(
    home: &Path,
    client: Client,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Snapshot, Error> {
    read_at(home, client, limit, cancel, SystemTime::now())
}
fn read_at(
    home: &Path,
    client: Client,
    limit: usize,
    cancel: &AtomicBool,
    now: SystemTime,
) -> Result<Snapshot, Error> {
    if !home.is_absolute() || !matches!(limit, 8 | 32) {
        return Err(Error::Invalid);
    }
    check(cancel)?;
    let clock = DateTime::<Utc>::from(now);
    let cutoff = (clock + chrono::Duration::hours(8))
        .date_naive()
        .checked_sub_days(Days::new(1))
        .ok_or(Error::Invalid)?;
    let mut result = Snapshot {
        source: client,
        as_of_ms: now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Invalid)?
            .as_millis() as u64,
        coverage: Coverage::default(),
        fields: vec![],
        days: vec![],
        history: None,
    };
    let coverage = &mut result.coverage;
    let (subdir, source, areas) = client.settings();
    let mut files = vec![];
    let root = home.join(subdir);
    for &area in areas {
        check(cancel)?;
        match enumerate_filtered(
            &root,
            area,
            &mut files,
            MAX_ENTRIES,
            Some((Some(cutoff), cancel)),
        ) {
            Directory::Read { issues, .. } => coverage.problems += issues.len(),
            Directory::Unavailable(Failure::NotFound) => coverage.missing += 1,
            _ => coverage.problems += 1,
        }
    }
    // The date in the rollout name orders file selection, never meter association.
    // Other clients' UUID names use deterministic lexical order, not recency.
    files.sort_by(|a, b| {
        b.relative
            .file_name()
            .cmp(&a.relative.file_name())
            .then(a.relative.cmp(&b.relative))
    });
    coverage.candidates = files.len();
    let mut buffers = Vec::new();
    let mut probes = 0;
    let mut attempts = 0;
    for (index, item) in files.iter().enumerate() {
        check(cancel)?;
        if attempts >= limit || probes >= MAX_PROBES {
            coverage.skipped = files.len() - index;
            break;
        }
        if item.horizon == 0 {
            coverage.held += 1;
            continue;
        }
        if item.horizon > FILE_LIMIT {
            coverage.too_large += 1;
            continue;
        }
        probes += 1;
        let data = match read_one(item, now, &mut attempts, cancel) {
            Ok(Selected::Accepted(b)) => b,
            Ok(Selected::Held) => {
                coverage.held += 1;
                continue;
            }
            Ok(Selected::Oversize) => {
                coverage.too_large += 1;
                continue;
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => {
                coverage.changed += 1;
                continue;
            }
        };
        if !source.is_antigravity() {
            buffers.push(data);
            continue;
        }
        match antigravity_inspect::inspect_bytes(source, &data, None) {
            Ok(shape) => {
                coverage.read += 1;
                coverage.lines += shape.lines;
                coverage.invalid += shape.invalid;
                coverage.partial += u32::from(shape.partial_tail);
                coverage.primary += shape.with_usage;
                coverage.role_rows += shape.role_source;
                coverage.unknown_source += shape.unknown_source;
                coverage.response_rows += shape.with_response;
                coverage.model_rows += shape.with_model;
            }
            Err(antigravity_inspect::Error::TooLarge) => coverage.too_large += 1,
            Err(antigravity_inspect::Error::MismatchedClient) => coverage.mismatch += 1,
            Err(_) => coverage.problems += 1,
        }
    }
    check(cancel)?;
    if !buffers.is_empty() {
        let refs: Vec<_> = buffers.iter().map(Vec::as_slice).collect();
        let r = usage_snapshot::analyze(source, &refs).map_err(|_| Error::Unavailable)?;
        coverage.read = r.files as usize;
        coverage.held += r.held_contexts as usize;
        coverage.too_large += r.rejected_files.saturating_sub(r.held_contexts) as usize;
        coverage.lines = r.lines;
        coverage.invalid = r.invalid;
        coverage.partial = r.tail;
        coverage.primary = r.primary_rows;
        coverage.unique = r.eligible_keys;
        coverage.repeated = r.repeated_rows;
        coverage.conflicts = r.excluded_keys;
        coverage.unkeyed = r.missing_key;
        coverage.secondary = r.other_meter_rows;
        coverage.counters = r.counter_rows;
        result.fields = r.fields.iter().map(Measure::from).collect();
        result.days = r
            .days
            .iter()
            .map(|(date, output)| Day {
                date: date.clone(),
                output: output.into(),
            })
            .collect();
    }
    check(cancel)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, symlink},
        path::PathBuf,
        sync::atomic::AtomicUsize,
    };

    pub(super) struct Fixture(pub(super) PathBuf);
    impl Fixture {
        pub(super) fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
            fs::create_dir_all(&root).unwrap();
            let path = root.join(format!(
                "local-stats-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
        pub(super) fn file(&self, relative: &str, content: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }
        fn snapshot(&self, client: Client, limit: usize) -> Snapshot {
            read_at(
                &self.0,
                client,
                limit,
                &AtomicBool::new(false),
                SystemTime::now() + Duration::from_secs(72 * 3600),
            )
            .unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn validates_bounds_before_discovery_and_handles_missing_folders() {
        let home = Fixture::new();
        let stopped = AtomicBool::new(true);
        assert_eq!(
            read(&home.0, Client::Codex, 8, &stopped).unwrap_err(),
            Error::Cancelled
        );
        assert_eq!(
            read(&home.0, Client::Codex, 33, &stopped).unwrap_err(),
            Error::Invalid
        );
        assert_eq!(
            read(Path::new("."), Client::Codex, 8, &stopped).unwrap_err(),
            Error::Invalid
        );
        let empty = home.snapshot(Client::Codex, 32);
        assert_eq!((empty.coverage.missing, empty.coverage.read), (2, 0));
        assert!(empty.fields.is_empty() && empty.days.is_empty());
    }

    #[test]
    fn kimi_only_reads_quiet_main_and_returns_anonymous_exact_counters() {
        let home = Fixture::new();
        let main = ".kimi-code/sessions/wm_private/session_private/agents/main/wire.jsonl";
        let bytes = concat!(
            r#"{"type":"context.append_loop_event","agentId":"main","sessionId":"private","time":1735747200000,"event":{"type":"step.end","uuid":"private","turnId":"private","messageId":"private","usage":{"inputOther":0,"output":9007199254740993}}}"#,
            "\n"
        );
        let path = home.file(main, bytes);
        home.file(&main.replace("main", "child"), bytes);
        let now = read(&home.0, Client::Kimi, 8, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            (
                now.coverage.candidates,
                now.coverage.held,
                now.coverage.read
            ),
            (1, 1, 0)
        );
        let snapshot = home.snapshot(Client::Kimi, 8);
        assert_eq!((snapshot.coverage.read, snapshot.coverage.unique), (1, 1));
        assert_eq!(snapshot.fields[0].sum.as_deref(), Some("0"));
        assert!(snapshot.fields[1].sum.is_none());
        assert_eq!(snapshot.fields[2].sum.as_deref(), Some("9007199254740993"));
        assert_eq!(snapshot.days[0].date, "2025-01-02");
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(!json.contains("private") && !json.contains("wire.jsonl"));
        assert_eq!(fs::read_to_string(path).unwrap(), bytes);
    }

    #[test]
    fn codex_ignores_active_filenames_rejects_forks_and_deduplicates_archives() {
        let home = Fixture::new();
        let file = ".codex/sessions/2024/01/01/rollout-2024-01-01T01-01-01-id.jsonl";
        let bytes = concat!(
            r#"{"type":"session_meta","payload":{"id":"private","source":"vscode"}}"#,
            "\n",
            r#"{"type":"response_item","timestamp":"2024-01-01T00:00:00Z","payload":{"type":"synthetic_meter","response_id":"private","usage":{"input_tokens":1,"cached_input_tokens":0,"output_tokens":2,"reasoning_output_tokens":1,"total_tokens":3}}}"#,
            "\n"
        );
        home.file(file, bytes);
        home.file(
            &file.replace("sessions/2024/01/01", "archived_sessions"),
            bytes,
        );
        home.file(
            &file.replace("id.jsonl", "fork.jsonl"),
            &bytes.replace("\"source\":", "\"parent_thread_id\":\"other\",\"source\":"),
        );
        home.file(&file.replace("2024-01-01", "9999-01-01"), bytes);
        home.file(&file.replace("2024/01/01", "9999/01/01"), bytes);
        home.file(&file.replace("2024-01-01T", "undated-"), bytes);
        let c = home.snapshot(Client::Codex, 8).coverage;
        assert_eq!((c.candidates, c.read, c.held), (3, 2, 1));
        assert_eq!((c.primary, c.repeated, c.unique), (2, 1, 1));
    }

    #[test]
    fn antigravity_clients_are_independent_and_refused_claims_consume_slots() {
        let home = Fixture::new();
        let file = ".gemini/antigravity/brain/room/.system_generated/logs/transcript.jsonl";
        for n in 0..10 {
            home.file(
                &file.replace("room", &format!("room{n}")),
                "{\"client\":\"antigravity_ide\"}\n",
            );
        }
        home.file(
            &file.replace("antigravity", "antigravity-ide"),
            "{\"source\":\"MODEL\"}\n{\"source\":\"other\"}\n",
        );
        let app = home.snapshot(Client::AntigravityApp, 8).coverage;
        assert_eq!((app.read, app.mismatch, app.skipped), (0, 8, 2));
        let ide = home.snapshot(Client::AntigravityIde, 8);
        assert_eq!(
            (
                ide.coverage.read,
                ide.coverage.role_rows,
                ide.coverage.unknown_source
            ),
            (1, 1, 1)
        );
        assert!(ide.fields.is_empty() && ide.days.is_empty());
    }

    #[test]
    fn refuse_links_oversized_files_and_post_discovery_replacement() {
        let home = Fixture::new();
        let name = ".kimi-code/sessions/wm_room/session_first/agents/main/wire.jsonl";
        let path = home.file(name, "{}\n");
        let item = super::super::discover(super::super::Roots {
            kimi: Some(&home.0.join(".kimi-code")),
            codex: None,
        })
        .files
        .pop()
        .unwrap();
        let alias = home.0.join("moved");
        fs::rename(&path, &alias).unwrap();
        home.file(name, "{}\n");
        assert!(open(&item).is_err());
        let next = home.file(&name.replace("first", "second"), "");
        File::options()
            .write(true)
            .open(next)
            .unwrap()
            .set_len(FILE_LIMIT + 1)
            .unwrap();
        let linked = home.0.join(name.replace("first", "linked"));
        fs::create_dir_all(linked.parent().unwrap()).unwrap();
        symlink(&alias, &linked).unwrap();
        let hard = home.0.join(name.replace("first", "hard"));
        fs::create_dir_all(hard.parent().unwrap()).unwrap();
        fs::hard_link(&alias, &hard).unwrap();
        let c = home.snapshot(Client::Kimi, 8).coverage;
        assert_eq!(
            (c.candidates, c.read, c.too_large, c.problems),
            (2, 1, 1, 2)
        );
    }

    fn history_step(id: &str, time: i64, output: u64) -> String {
        let event = serde_json::json!({
            "type":"context.append_loop_event", "agentId":"main", "time":time,
            "event":{"type":"step.end","uuid":id,"turnId":"turn","messageId":"message",
                "usage":{"output":output}}
        });
        format!("{event}\n")
    }

    #[test]
    fn history_reads_all_kimi_main_files_and_events_past_the_sample_limits() {
        let home = Fixture::new();
        let name = ".kimi-code/sessions/wm_test/session_big/agents/main/wire.jsonl";
        let today = DateTime::<Utc>::from(SystemTime::now());
        let early = 1_262_304_000_000;
        let mut data = history_step("first", early, 7);
        let filler = format!("{{\"type\":\"note\",\"text\":\"{}\"}}\n", "x".repeat(4096));
        data.push_str(&filler.repeat(513));
        data.push_str(&history_step("last", today.timestamp_millis(), 11));
        assert!(data.len() > usage_snapshot::MAX_BYTES);
        let path = home.file(name, &data);
        let mut bytes = data.len();
        for n in 0..35 {
            let row = history_step(&format!("step-{n}"), early, 1);
            home.file(&name.replace("session_big", &format!("session_{n}")), &row);
            bytes += row.len();
        }
        let misplaced = history_step("child", early, 100);
        home.file(&name.replace("/main/", "/worker/"), &misplaced);
        bytes += misplaced.len();

        let s = read_history(&home.0, Client::Kimi, &AtomicBool::new(false)).unwrap();
        let h = s.history.as_ref().unwrap();
        let c = &s.coverage;
        assert_eq!((c.candidates, h.scanned, c.read), (37, 37, 36));
        assert_eq!((c.skipped, c.held, c.too_large, c.changed), (0, 1, 0, 0));
        assert_eq!((c.lines, c.invalid, c.unique), (550, 0, 37));
        assert_eq!(h.bytes, bytes.to_string());
        assert_eq!(s.fields[2].sum.as_deref(), Some("53"));
        assert_eq!(s.days.len(), 2);
        assert_eq!(s.days[0].date, "2010-01-01");
        assert_eq!(s.days[0].output.sum.as_deref(), Some("42"));
        assert_eq!(
            s.days[1].date,
            (today + chrono::Duration::hours(8))
                .date_naive()
                .to_string()
        );
        assert_eq!(s.days[1].output.sum.as_deref(), Some("11"));
        assert_eq!(fs::read_to_string(path).unwrap(), data);
    }

    #[test]
    fn full_kimi_graph_requires_a_reachable_spawn_in_the_same_session() {
        let home = Fixture::new();
        let add = |room: &str, agent: &str, events: &str| {
            home.file(
                &format!(".kimi-code/sessions/wm_test/session_{room}/agents/{agent}/wire.jsonl"),
                events,
            )
        };
        let step = |agent: &str, output| {
            history_step(agent, 1_735_747_200_000, output)
                .replace("\"main\"", &format!("\"{agent}\""))
                .replace(
                    "\"usage\":",
                    r#""model":"gpt-5.4-mini","llmStreamDurationMs":1000,"usage":"#,
                )
        };
        let spawn = |a: &str, b: &str| {
            format!(
                "{}\n",
                serde_json::json!({
            "type":"subagent.spawned","parentAgentId":a,"subagentId":b})
            )
        };
        add("one", "main", &(step("main", 3) + &spawn("main", "a")));
        add("one", "a", &(step("a", 7) + &spawn("a", "b")));
        add("one", "b", &step("b", 9));
        add("one", "z", &(step("z", 999) + &spawn("z", "y")));
        add("one", "y", &(step("y", 888) + &spawn("y", "z")));
        add("two", "orphan", &step("orphan", 500));
        let s = read_history(&home.0, Client::Kimi, &AtomicBool::new(false)).unwrap();
        let h = s.history.as_ref().unwrap();
        assert_eq!((h.agent_files, h.agent_keys, h.held_rows), (5, 2, 3));
        assert_eq!(
            (s.coverage.unique, s.fields[2].sum.as_deref()),
            (3, Some("19"))
        );
        assert_eq!(h.breakdown.len(), 1);
        let b = &h.breakdown[0];
        assert_eq!(
            (b.model.as_deref(), b.records, b.timed),
            (Some("gpt-5.4-mini"), 3, 3)
        );
        assert_eq!(b.generation_ms.as_deref(), Some("3000"));
        assert_eq!(b.timed_output.as_deref(), Some("19"));
        let sample = home.snapshot(Client::Kimi, 8);
        assert_eq!((sample.coverage.candidates, sample.coverage.unique), (1, 1));
    }

    #[test]
    fn full_codex_binds_each_response_to_its_thread_and_keeps_parent_mirrors_out() {
        use serde_json::json;
        let home = Fixture::new();
        let header = |payload| json!({"type":"session_meta","payload":payload});
        let root = header(json!({"id":"root","source":"vscode","session_id":"root"}));
        let child = header(
            json!({"id":"child","session_id":"root","parent_thread_id":"root",
            "forked_from_id":"root","source":{"subagent":{"thread_spawn":{"parent_thread_id":"root"}}}}),
        );
        let fork = header(
            json!({"id":"fork","session_id":"fork","forked_from_id":"root","source":"vscode"}),
        );
        let meter = |id: &str, thread: &str, session: &str, out: u64| {
            json!({"type":"event_msg",
            "timestamp":"2026-01-01T00:00:00Z",
            "payload":{"response_id":id,"thread_id":thread,"session_id":session,"model":"gpt-5.4-mini",
                "usage":{"input_tokens":10,"cached_input_tokens":2,"output_tokens":out,
                         "reasoning_output_tokens":1,"total_tokens":10+out}}})
        };
        let one = meter("r1", "root", "root", 3);
        let two = meter("r2", "child", "root", 5);
        let three = meter("r3", "fork", "fork", 7);
        let mirror = json!({"type":"event_msg","payload":{"response_id":"r2","token_usage":two["payload"]["usage"]}});
        let unknown = meter("orphan", "child", "wrong", 999);
        let file = |id: &str| format!(".codex/sessions/2026/01/01/rollout-{id}.jsonl");
        home.file(&file("z"), &format!("{root}\n{one}\n{mirror}\n"));
        home.file(
            &file("a"),
            &format!("{child}\n{root}\n{one}\n{unknown}\n{two}\n"),
        );
        home.file(&file("b"), &format!("{fork}\n{one}\n{three}\n"));
        home.file(
            ".codex/archived_sessions/rollout-c.jsonl",
            &format!("{fork}\n{three}\n"),
        );
        let snap = read_history(&home.0, Client::Codex, &AtomicBool::new(false)).unwrap();
        let h = snap.history.as_ref().unwrap();
        assert_eq!((h.agent_files, h.fork_files, h.archive_files), (1, 2, 1));
        assert_eq!(
            (h.agent_keys, h.fork_keys, h.inherited, h.held_rows),
            (1, 1, 2, 3)
        );
        assert_eq!(
            (
                snap.coverage.unique,
                snap.coverage.repeated,
                snap.coverage.secondary
            ),
            (3, 1, 1)
        );
        assert_eq!(snap.fields[2].sum.as_deref(), Some("15"));
        assert_eq!(h.breakdown[0].records, 3);
        assert_eq!(h.breakdown[0].timed, 0);
        let serialized = serde_json::to_string(&snap).unwrap();
        assert!(
            !serialized.contains("orphan")
                && !serialized.contains("rollout")
                && !serialized.contains("root")
        );
    }

    #[test]
    fn history_resumes_after_an_oversize_line_and_defers_an_unterminated_meter() {
        use std::io::Write;
        let home = Fixture::new();
        let name = ".kimi-code/sessions/wm_test/session_big/agents/main/wire.jsonl";
        let row = |id: &str, output| history_step(id, 1_735_747_200_000, output);
        let path = home.file(name, &row("before", 5));
        let mut file = File::options().append(true).open(&path).unwrap();
        // A complete, valid JSON line just over 16 MiB, spanning many reader blocks.
        file.write_all(br#"{"type":"note","content":""#).unwrap();
        let chunk = vec![b'a'; 64 * 1024];
        for _ in 0..256 {
            file.write_all(&chunk).unwrap();
        }
        write!(
            file,
            "\"}}\r\n{}{}",
            row("after", 7),
            row("tail", 999).trim_end()
        )
        .unwrap();
        drop(file);
        let s = read_history(&home.0, Client::Kimi, &AtomicBool::new(false)).unwrap();
        let h = s.history.as_ref().unwrap();
        let c = &s.coverage;
        assert_eq!((c.read, c.lines, c.invalid, c.partial), (1, 3, 1, 1));
        assert_eq!((h.oversize_lines, c.unique), (1, 2));
        assert_eq!(h.bytes, fs::metadata(path).unwrap().len().to_string());
        assert_eq!(s.fields[2].sum.as_deref(), Some("12"));
    }

    #[test]
    fn history_counts_today_and_archived_codex_responses_once_and_stops_at_child_headers() {
        let home = Fixture::new();
        let now = DateTime::<Utc>::from(SystemTime::now());
        let today = (now + chrono::Duration::hours(8)).date_naive();
        let dir = format!(".codex/sessions/{}", today.format("%Y/%m/%d"));
        let rollout = format!("rollout-{today}T10-00-00-main.jsonl");
        let header = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"private\",\"source\":\"vscode\"}}\r\n";
        let meter = |id: &str, stamp: &str| {
            let event = serde_json::json!({
                "type":"response_item","timestamp":stamp,
                "payload":{"response_id":id,"usage":{"input_tokens":9,"cached_input_tokens":4,
                    "output_tokens":5,"reasoning_output_tokens":2,"total_tokens":14}}
            });
            format!("{event}\n")
        };
        let active = format!("{header}{}", meter("recent", &now.to_rfc3339()));
        let archived = format!("{active}{}", meter("early", "2012-05-01T00:00:00Z"));
        home.file(&format!("{dir}/{rollout}"), &active);
        home.file(&format!(".codex/archived_sessions/{rollout}"), &archived);
        let worker = header.replace(
            "\"vscode\"",
            r#"{"subagent":{"thread_spawn":{}}},"forked_from_id":"parent""#,
        );
        home.file(
            &format!("{dir}/rollout-{today}T10-00-00-agent.jsonl"),
            &format!("{worker}{}", meter("worker", &now.to_rfc3339())),
        );
        let mut bytes = active.len() + archived.len() + worker.len();
        for (name, claim) in [("fork", "forked_from_id"), ("worker", "parent_thread_id")] {
            let child = header.replace(
                "\"source\":",
                &format!("\"{claim}\":\"parent\",\"source\":"),
            );
            bytes += child.len();
            home.file(
                &format!("{dir}/rollout-{today}T10-00-00-{name}.jsonl"),
                &format!("{child}{}", meter(name, &now.to_rfc3339())),
            );
        }
        let s = read_history(&home.0, Client::Codex, &AtomicBool::new(false)).unwrap();
        let h = s.history.as_ref().unwrap();
        let c = &s.coverage;
        assert_eq!((h.scanned, c.read, h.archive_files, c.held), (5, 2, 1, 3));
        assert_eq!((h.agent_files, h.fork_files), (0, 0)); // both malformed headers were refused
        assert_eq!(h.bytes, bytes.to_string());
        assert_eq!((c.primary, c.repeated, c.unique, c.conflicts), (3, 1, 2, 0));
        assert_eq!(s.fields[4].sum.as_deref(), Some("28"));
        assert_eq!(s.days.len(), 2);
        assert_eq!(s.days[0].date, "2012-05-01");
        assert_eq!(s.days[1].date, today.to_string());
        assert_eq!(s.days[1].output.sum.as_deref(), Some("5"));
    }

    #[test]
    fn history_counts_app_native_steps_by_conversation_and_ignores_full_transcript_copies() {
        let home = Fixture::new();
        let file = ".gemini/antigravity/brain/private-room/.system_generated/logs/transcript.jsonl";
        let data = concat!(
            r#"{"type":"PLANNER_RESPONSE","source":"MODEL","status":"DONE","step_index":1,"created_at":"2025-01-01T16:00:00Z","model":"private-model","input_tokens":7,"cache_read_tokens":83,"output_tokens":4}"#,
            "\n"
        );
        home.file(file, data);
        home.file(&file.replace("private-room", "private-other"), data);
        home.file(
            &file.replace("transcript.jsonl", "transcript_full.jsonl"),
            data,
        );
        home.file(&file.replace("antigravity/", "antigravity-ide/"), data);
        let s = read_history(&home.0, Client::AntigravityApp, &AtomicBool::new(false)).unwrap();
        let c = &s.coverage;
        let h = s.history.as_ref().unwrap();
        assert_eq!((c.candidates, c.read, h.scanned), (2, 2, 2));
        assert_eq!((h.native_keys, c.unique, c.repeated), (2, 2, 0));
        assert_eq!(h.bytes, (2 * data.len()).to_string());
        assert_eq!(s.fields[0].sum.as_deref(), Some("14"));
        assert_eq!(s.fields[1].sum.as_deref(), Some("166"));
        assert_eq!(s.fields[2].sum.as_deref(), Some("8"));
        assert!(s.fields[3].sum.is_none() && s.fields[4].sum.is_none());
        assert_eq!(s.days[0].date, "2025-01-02");
        assert_eq!(s.days[0].output.sum.as_deref(), Some("8"));
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("private") && !json.contains("transcript"));
    }

    #[test]
    fn cancelled_history_returns_no_partial_snapshot_for_any_client() {
        let home = Fixture::new();
        let stopped = AtomicBool::new(true);
        assert_eq!(
            read_overview(&home.0, &stopped).unwrap_err(),
            Error::Cancelled
        );
        for client in [
            Client::Kimi,
            Client::Codex,
            Client::AntigravityApp,
            Client::AntigravityIde,
        ] {
            assert_eq!(
                read_history(&home.0, client, &stopped).unwrap_err(),
                Error::Cancelled
            );
        }
    }
}
