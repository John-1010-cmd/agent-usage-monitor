use super::*;
use crate::discovery::snapshot::{Client, history::read_with_cache, tests::Fixture};
use std::{fs, io::Write, os::unix::fs::symlink};

const CODEX: &str = ".codex/sessions/2026/01/01/rollout-current.jsonl";
const ARCHIVE: &str = ".codex/archived_sessions/rollout-copy.jsonl";

fn rollout(output: u64) -> String {
    let row = serde_json::json!({
        "type":"response_item","timestamp":"2026-01-01T00:00:00Z",
        "payload":{"response_id":"response","usage":{"input_tokens":9,"cached_input_tokens":4,
            "output_tokens":output,"reasoning_output_tokens":2,"total_tokens":9+output}}
    });
    format!(
        "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"test\",\"source\":\"vscode\"}}}}\n{row}\n"
    )
}

fn append(path: &Path, text: &str) {
    fs::File::options()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

// Assert both the actual parser path and every published field. An accidental
// return to full re-parsing would pass snapshot equivalence alone.
fn verify_update(home: &Fixture, client: Client, cache: &Cache, path: &Path, resumed_at: u64) {
    use crate::discovery::snapshot::{
        generation_key,
        history::{Sweep, load},
        usage_snapshot,
    };
    let stop = AtomicBool::new(false);
    let (_, source, areas) = client.settings();
    let meta = path.metadata().unwrap();
    let item = Candidate {
        area: areas[0],
        relative: path.strip_prefix("/").unwrap().to_owned(),
        stream: generation_key(&meta),
        horizon: meta.len(),
    };
    let sweep = if source.is_antigravity() {
        Sweep::Antigravity(ag::History::new(source))
    } else {
        Sweep::Standard(usage_snapshot::History::new(source).unwrap())
    };
    let mut stats = FileStats::default();
    let mut stage = sweep.stage(&item).unwrap();
    let previous = cache.current(source).unwrap();
    load(&item, &mut stage, &mut stats, &stop, &previous).unwrap();
    assert_eq!(stats.resumed_at, resumed_at);
    let snapshot = |provider: &Cache| {
        let mut result = read_with_cache(&home.0, client, &stop, provider).unwrap();
        result.as_of_ms = 0;
        serde_json::to_value(result).unwrap()
    };
    assert_eq!(snapshot(cache), snapshot(&Cache::default()));
}

#[test]
fn codex_incremental_scans_revalidate_the_entire_prefix_and_header() {
    let home = Fixture::new();
    let cache = Cache::default();
    let stop = AtomicBool::new(false);
    let path = home.file(CODEX, &rollout(4));
    read_with_cache(&home.0, Client::Codex, &stop, &cache).unwrap();
    let verify = |offset| verify_update(&home, Client::Codex, &cache, &path, offset);
    let length = || path.metadata().unwrap().len();
    let before = length();
    let next = rollout(6).replace("\"response\"", "\"second\"");
    append(&path, next.split_once('\n').unwrap().1);
    verify(before);
    let second = length();
    append(&path, rollout(4).split_once('\n').unwrap().1);
    verify(second);
    let repeated = read_with_cache(&home.0, Client::Codex, &stop, &cache).unwrap();
    assert_eq!(
        (repeated.coverage.unique, repeated.coverage.repeated),
        (2, 1)
    );

    // A longer in-place rewrite in the middle of a file is not an append.
    let changed = fs::read_to_string(&path)
        .unwrap()
        .replace("\"second\"", "\"third\"");
    fs::write(&path, changed + &"{\"type\":\"note\"}\n".repeat(8192)).unwrap();
    verify(0);
    fs::write(&path, rollout(8)).unwrap();
    verify(0);
    let old = length();
    append(&path, "{\"type\":\"note\"");
    verify(old);
    append(&path, "}\r\n");
    verify(0);
    fs::write(
        &path,
        rollout(4).replace("vscode", "unsupported") + &"x".repeat(1024),
    )
    .unwrap();
    verify(0);
    assert!(cache.current(Source::Codex).unwrap().is_empty());
}

#[test]
fn kimi_incremental_scan_keeps_cross_boundary_deduplication() {
    let home = Fixture::new();
    let cache = Cache::default();
    let row = concat!(
        r#"{"type":"context.append_loop_event","agentId":"main","event":{"type":"step.end","uuid":"s","turnId":"t","messageId":"m","usage":{"output":7}}}"#,
        "\n"
    );
    let path = home.file(
        ".kimi-code/sessions/wm_test/session_first/agents/main/wire.jsonl",
        row,
    );
    let stop = AtomicBool::new(false);
    read_with_cache(&home.0, Client::Kimi, &stop, &cache).unwrap();
    append(&path, row);
    verify_update(&home, Client::Kimi, &cache, &path, row.len() as u64);
    let repeated = read_with_cache(&home.0, Client::Kimi, &stop, &cache).unwrap();
    assert_eq!(
        (repeated.coverage.unique, repeated.coverage.repeated),
        (1, 1)
    );
}

#[test]
fn antigravity_appends_do_not_erase_earlier_version_declarations() {
    let home = Fixture::new();
    let cache = Cache::default();
    let row = concat!(
        r#"{"clientVersion":"2.3","type":"PLANNER_RESPONSE","source":"MODEL","status":"DONE","step_index":1,"created_at":"2025-01-01T16:00:00Z","model":"private-model","input_tokens":7,"cache_read_tokens":83,"output_tokens":4}"#,
        "\n"
    );
    let path = home.file(
        ".gemini/antigravity/brain/room-1/.system_generated/logs/transcript.jsonl",
        row,
    );
    let stop = AtomicBool::new(false);
    let read = || read_with_cache(&home.0, Client::AntigravityApp, &stop, &cache).unwrap();
    assert_eq!(read().coverage.unique, 1);
    append(&path, &row.replace("index\":1", "index\":2"));
    verify_update(
        &home,
        Client::AntigravityApp,
        &cache,
        &path,
        row.len() as u64,
    );
    assert_eq!(read().coverage.unique, 2);
    append(&path, &row.replace("2.3", "2.4"));
    append(&path, &row.repeat(500));
    verify_update(
        &home,
        Client::AntigravityApp,
        &cache,
        &path,
        2 * row.len() as u64,
    );
    assert_eq!(read().coverage.mismatch, 1);
}

#[test]
fn cached_current_is_reconciled_with_new_rewritten_and_removed_archives() {
    let home = Fixture::new();
    let cache = Cache::default();
    let stop = AtomicBool::new(false);
    let read = || read_with_cache(&home.0, Client::Codex, &stop, &cache).unwrap();
    home.file(CODEX, &rollout(4));
    let first = read();
    let prior = cache.begin(Source::Codex).previous;
    let (id, original) = prior.first_key_value().unwrap();
    let again = read();
    assert!(Arc::ptr_eq(
        &original.stage,
        &cache.begin(Source::Codex).previous[id].stage
    ));
    assert_eq!(first.history.unwrap().bytes, again.history.unwrap().bytes);
    assert_eq!(again.fields[2].sum.as_deref(), Some("4"));

    let archive = home.file(ARCHIVE, &rollout(4));
    let duplicate = read();
    assert_eq!(
        (duplicate.coverage.unique, duplicate.coverage.repeated),
        (1, 1)
    );
    assert_eq!(duplicate.history.unwrap().archive_files, 1);
    let stamp = archive.metadata().unwrap().modified().unwrap();
    home.file(ARCHIVE, &rollout(5));
    fs::File::options()
        .write(true)
        .open(&archive)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let changed = read();
    assert_eq!(
        (changed.coverage.unique, changed.coverage.conflicts),
        (0, 1)
    );
    fs::remove_file(archive).unwrap();
    assert_eq!(read().fields[2].sum.as_deref(), Some("4"));
    let last = cache.begin(Source::Codex).previous;
    assert_eq!(last.len(), 1);
    assert!(Arc::ptr_eq(&last[id].stage, &original.stage));
}

#[test]
fn a_completed_tail_and_replacement_supersede_cached_rows_and_links_never_restore_them() {
    let home = Fixture::new();
    let cache = Cache::default();
    let read = || read_with_cache(&home.0, Client::Codex, &AtomicBool::new(false), &cache).unwrap();
    let path = home.file(CODEX, rollout(4).trim_end());
    assert_eq!(read().coverage.partial, 1);
    assert_eq!(read().coverage.unique, 0);
    fs::File::options()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    assert_eq!(read().coverage.unique, 1);
    let moved = home.0.join("moved");
    fs::rename(&path, &moved).unwrap();
    home.file(CODEX, &rollout(8));
    assert_eq!(read().fields[2].sum.as_deref(), Some("8"));
    let linked = home.0.join("linked");
    fs::hard_link(&path, &linked).unwrap();
    assert_eq!(read().coverage.read, 0);
    fs::remove_file(linked).unwrap();
    assert_eq!(read().coverage.read, 1);
    fs::remove_file(&path).unwrap();
    symlink(moved, &path).unwrap();
    assert_eq!(read().coverage.read, 0);
    assert!(cache.begin(Source::Codex).previous.is_empty());
}

#[test]
fn cancellation_preserves_prior_entries_and_clear_invalidates_pending_publish() {
    let home = Fixture::new();
    home.file(CODEX, &rollout(4));
    let cache = Cache::default();
    read_with_cache(&home.0, Client::Codex, &AtomicBool::new(false), &cache).unwrap();
    assert_eq!(
        cache.begin(Source::Codex).publish(&AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    let mut pending = cache.begin(Source::Codex);
    assert_eq!(pending.previous.len(), 1);
    pending.next = (*pending.previous).clone();
    cache.clear();
    assert_eq!(
        pending.publish(&AtomicBool::new(false)),
        Err(Error::Cancelled)
    );
    assert!(cache.begin(Source::Codex).previous.is_empty());
}

#[test]
fn cached_kimi_worker_requires_the_current_parents_spawn() {
    let home = Fixture::new();
    let cache = Cache::default();
    let read = || read_with_cache(&home.0, Client::Kimi, &AtomicBool::new(false), &cache).unwrap();
    let main = ".kimi-code/sessions/wm_test/session_first/agents/main/wire.jsonl";
    let worker = main.replace("/main/", "/worker/");
    home.file(&worker, concat!(
        r#"{"type":"context.append_loop_event","agentId":"worker","event":{"type":"step.end","uuid":"s","turnId":"t","messageId":"m","usage":{"output":7}}}"#,
        "\n"
    ));
    assert_eq!(read().coverage.unique, 0);
    let parent = home.file(
        main,
        concat!(
            r#"{"type":"subagent.spawned","parentAgentId":"main","subagentId":"worker"}"#,
            "\n"
        ),
    );
    assert_eq!(read().coverage.unique, 1);
    fs::remove_file(parent).unwrap();
    assert_eq!(read().coverage.unique, 0);
}

#[test]
#[ignore = "opt-in cold and warm full-history scan over generated fixtures"]
fn synthetic_history_refresh() {
    use crate::discovery::snapshot::read_overview;
    use std::time::Instant;
    let home = Fixture::new();
    let filler = format!("{{\"type\":\"note\",\"text\":\"{}\"}}\n", "x".repeat(4_096)).repeat(64);
    for n in 0..96 {
        let data = rollout(4)
            .replace("\"response\"", &format!("\"r-{n}\""))
            .replace("\"test\"", &format!("\"session-{n}\""));
        home.file(
            &CODEX.replace("current", &format!("current-{n}")),
            &(data + &filler),
        );
    }
    for n in 0..32 {
        let row = serde_json::json!({
            "type":"context.append_loop_event","agentId":"main","time":1_750_000_000_000_i64,
            "event":{"type":"step.end","uuid": format!("k-{n}"),"turnId":"t","messageId":"m","usage":{"output":7}}
        });
        home.file(
            &format!(".kimi-code/sessions/wm_test/session_{n}/agents/main/wire.jsonl"),
            &format!("{row}\n{filler}"),
        );
        let row = r#"{"type":"PLANNER_RESPONSE","source":"MODEL","status":"DONE","step_index":1,"created_at":"2025-01-01T16:00:00Z","model":"private-model","input_tokens":7,"cache_read_tokens":83,"output_tokens":4}"#;
        home.file(
            &format!(".gemini/antigravity/brain/room-{n}/.system_generated/logs/transcript.jsonl"),
            &format!("{row}\n{filler}"),
        );
    }
    let mut expected = None;
    for run in ["cold", "warm1", "warm2", "warm3"] {
        let start = Instant::now();
        let overview = read_overview(&home.0, &AtomicBool::new(false)).unwrap();
        let elapsed = start.elapsed();
        let mut output = serde_json::to_value(overview).unwrap();
        let mut bytes = 0u64;
        for (name, count) in [("codex", 96), ("kimi", 32), ("antigravity_app", 32)] {
            let snapshot = &mut output[name];
            assert_eq!(snapshot["coverage"]["unique"], count);
            bytes += snapshot["history"]["bytes"]
                .as_str()
                .unwrap()
                .parse::<u64>()
                .unwrap();
            snapshot["asOfMs"] = serde_json::Value::Null;
        }
        println!(
            "{run} files=160 bytes={bytes} elapsed_ms={:.2}",
            elapsed.as_secs_f64() * 1_000.
        );
        if let Some(ref prior) = expected {
            assert_eq!(prior, &output);
        } else {
            expected = Some(output);
        }
    }
}
