use super::*;
use crate::discovery::snapshot::{read_overview, tests::Fixture};
use std::{fs, sync::atomic::Ordering, time::Instant};

const CODEX: &str = ".codex/sessions/2026/01/01/rollout-private-log.jsonl";
const ARCHIVE: &str = ".codex/archived_sessions/rollout-copy.jsonl";
const KIMI: &str = ".kimi-code/sessions/wm_private/session_private/agents/main/wire.jsonl";
const APP: &str = ".gemini/antigravity/brain/private-room/.system_generated/logs/transcript.jsonl";
const FIRST: &str =
    r#"{"type":"session_meta","payload":{"id":"private-thread","source":"vscode"}}"#;
const KIMI_ROW: &str = r#"{"type":"context.append_loop_event","agentId":"main","time":1750000000000,"event":{"type":"step.end","uuid":"private-step","turnId":"private-turn","messageId":"private-message","usage":{"output":7}}}"#;
const APP_ROW: &str = r#"{"clientVersion":"2.3","type":"PLANNER_RESPONSE","source":"MODEL","status":"DONE","step_index":1,"created_at":"2025-01-01T16:00:00Z","model":"private-model","input_tokens":7,"cache_read_tokens":83,"output_tokens":4}"#;

fn meter(id: usize) -> String {
    let row = serde_json::json!({"type":"response_item","timestamp":"2026-01-01T00:00:00Z",
        "payload":{"response_id":format!("private-response-{id}"),"model":"gpt-6.3-astra",
            "usage":{"input_tokens":9,"cached_input_tokens":4,"output_tokens":4,"reasoning_output_tokens":2,"total_tokens":13}}});
    format!("{row}\n")
}

fn fixture() -> Fixture {
    let home = Fixture::new();
    home.file(
        CODEX,
        &format!(
            "{FIRST}\n{}{}",
            meter(1),
            "{\"type\":\"note\",\"message\":\"private-text\"}\n"
        ),
    );
    home.file(KIMI, &format!("{KIMI_ROW}\n"));
    home.file(APP, &format!("{APP_ROW}\n"));
    home
}

fn results(mut batch: Overview) -> serde_json::Value {
    for slot in [
        &mut batch.codex,
        &mut batch.antigravity_app,
        &mut batch.kimi,
    ] {
        slot.as_mut().unwrap().as_of_ms = 0;
    }
    serde_json::to_value(batch).unwrap()
}

#[test]
fn restart_reuses_each_projection_and_preserves_the_complete_read() {
    let home = fixture();
    let stop = AtomicBool::new(false);
    let fresh = CandidateCache::default();
    assert!(fresh.preview(&home.0).codex.is_none());
    let completed = Mutex::new(Vec::new());
    let batch = fresh
        .overview(&home.0, &stop, |s| completed.lock().unwrap().push(s.source))
        .unwrap();
    let expected = results(read_overview(&home.0, &stop).unwrap());
    assert_eq!(results(batch), expected);
    let restart = CandidateCache::default();
    assert_eq!(results(restart.preview(&home.0)), expected);
    for client in [Client::Codex, Client::Kimi, Client::AntigravityApp] {
        assert!(completed.lock().unwrap().contains(&client));
        let bytes = disk::load(&home.0, client).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for forbidden in [
            "private-",
            "wm_private",
            "session_private",
            ".jsonl",
            "/agents/",
            "PLANNER_RESPONSE",
        ] {
            assert!(!text.contains(forbidden), "{forbidden}");
        }
        let source = client.settings().1;
        let files = decode(source, &bytes, &stop).unwrap();
        assert_eq!(files.len(), 1);
        let saved = files.values().next().unwrap().stage.clone();
        restart.memory.seed(source, files);
        let snapshot = restart.read(&home.0, client, &stop).unwrap();
        assert_eq!(snapshot.coverage.unique, 1);
        let current = restart.memory.current(source).unwrap();
        assert!(Arc::ptr_eq(&current.values().next().unwrap().stage, &saved));
    }
    let next = CandidateCache::default();
    let before = disk::load(&home.0, Client::Codex).unwrap();
    assert_eq!(
        results(next.overview(&home.0, &stop, |_| {}).unwrap()),
        expected
    );
    assert_eq!(before, disk::load(&home.0, Client::Codex).unwrap());
    assert!(next.clear(&home.0));
    assert!(next.memory.current(Source::Codex).is_none());
    assert!(CandidateCache::default().preview(&home.0).codex.is_none());
    assert!(home.0.join(CODEX).exists());
}

#[test]
fn restart_checks_growth_archive_rewrites_partial_tails_and_deleted_files() {
    let home = fixture();
    let stop = AtomicBool::new(false);
    let check = || {
        let current = CandidateCache::default()
            .overview(&home.0, &stop, |_| {})
            .unwrap();
        let cold = read_batch(&stop, |client| {
            read_with_cache(&home.0, client, &stop, &Cache::default()).ok()
        })
        .unwrap();
        assert_eq!(results(current), results(cold));
    };
    check();
    let path = home.0.join(CODEX);
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(meter(2).as_bytes())
        .unwrap();
    home.file(ARCHIVE, &format!("{FIRST}\n{}", meter(1)));
    home.file(
        APP,
        &format!("{APP_ROW}\n{}\n", APP_ROW.replace("2.3", "2.4")),
    );
    check();
    home.file(
        ARCHIVE,
        &format!(
            "{FIRST}\n{}",
            meter(1).replace("output_tokens\":4", "output_tokens\":5")
        ),
    );
    home.file(
        KIMI,
        &format!(
            "{KIMI_ROW}\n{}",
            KIMI_ROW.replace("private-step", "private-next")
        ),
    );
    check();
    fs::remove_file(path).unwrap();
    fs::remove_file(home.0.join(APP)).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(home.0.join(KIMI))
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    check();
}

#[test]
fn cancelled_or_cleared_publications_cannot_restore_old_disk_results() {
    let home = fixture();
    let cache = CandidateCache::default();
    let stop = AtomicBool::new(false);
    cache.read(&home.0, Client::Codex, &stop).unwrap();
    let old = disk::load(&home.0, Client::Codex).unwrap();
    home.file(CODEX, &format!("{FIRST}\n{}", meter(3)));
    assert!(matches!(
        cache.scan(&home.0, Client::Codex, &stop, &|_| stop
            .store(true, Ordering::Release)),
        Err(Error::Cancelled)
    ));
    assert_eq!(disk::load(&home.0, Client::Codex).unwrap(), old);
    stop.store(false, Ordering::Release);
    let _ = cache.scan(&home.0, Client::Codex, &stop, &|_| {
        assert!(cache.clear(&home.0))
    });
    assert!(disk::load(&home.0, Client::Codex).is_none());
    // A valid container with a stale payload must also fall back to a scan.
    assert!(disk::save(&home.0, Client::Codex, b"obsolete schema"));
    let restart = CandidateCache::default();
    assert!(restart.preview(&home.0).codex.is_none());
    assert_eq!(
        restart
            .read(&home.0, Client::Codex, &stop)
            .unwrap()
            .coverage
            .unique,
        1
    );
    assert!(restart.preview(&home.0).codex.is_some());
}

#[test]
fn a_large_projection_does_not_block_later_files_within_budget() {
    let home = fixture();
    let stop = AtomicBool::new(false);
    let memory = Cache::default();
    read_with_cache(&home.0, Client::Codex, &stop, &memory).unwrap();
    let entries = memory.current(Source::Codex).unwrap();
    let small = entries.values().next().unwrap().clone();
    home.file(
        CODEX,
        &format!("{FIRST}\n{}", (0..40).map(meter).collect::<String>()),
    );
    read_with_cache(&home.0, Client::Codex, &stop, &memory).unwrap();
    let entries = memory.current(Source::Codex).unwrap();
    let large = entries.values().next().unwrap().clone();
    let files = Entries::from([([1; 32], large), ([2; 32], small)]);
    let mut out = Buffer(vec![0; disk::CAP - 8192]);
    append_files(&mut out, &files, &stop).unwrap();
    let decoded = decode(Source::Codex, &out.0, &stop).unwrap();
    assert_eq!(decoded.len(), 1);
    assert!(decoded.contains_key(&[2; 32]));
}

#[test]
fn a_cache_evicted_by_the_os_is_repopulated_even_on_an_unchanged_scan() {
    let home = fixture();
    let stop = AtomicBool::new(false);
    let owner = CandidateCache::default();
    owner.read(&home.0, Client::Codex, &stop).unwrap();
    assert!(disk::clear(&home.0));
    owner.read(&home.0, Client::Codex, &stop).unwrap();
    assert!(disk::load(&home.0, Client::Codex).is_some());
}

#[test]
#[ignore = "isolated performance comparison, run in release mode"]
fn benchmark_restart() {
    let home = fixture();
    let mut log = String::new();
    let note = format!(
        "{{\"type\":\"note\",\"message\":\"{}\"}}\n",
        "x".repeat(8192)
    );
    for n in 0..120 {
        log.clear();
        log.push_str(FIRST);
        log.push('\n');
        for i in 0..150 {
            log.push_str(&note);
            log.push_str(&meter(n * 150 + i + 10));
        }
        home.file(
            &format!(".codex/sessions/2026/01/01/rollout-{n}.jsonl"),
            &log,
        );
    }
    let stop = AtomicBool::new(false);
    let cache = CandidateCache::default();
    let start = Instant::now();
    let reference = cache.overview(&home.0, &stop, |_| {}).unwrap();
    let cold = start.elapsed();
    let baseline = results(reference);
    let size = disk::load(&home.0, Client::Codex).unwrap().len();
    let cache = CandidateCache::default();
    let start = Instant::now();
    let preview = cache.preview(&home.0);
    let preview_time = start.elapsed();
    assert_eq!(results(preview), baseline);
    for name in ["restart", "refresh", "append"] {
        if name == "append" {
            fs::OpenOptions::new()
                .append(true)
                .open(home.0.join(CODEX))
                .unwrap()
                .write_all(meter(2).as_bytes())
                .unwrap();
        }
        let start = Instant::now();
        let current = cache.overview(&home.0, &stop, |_| {}).unwrap();
        let duration = start.elapsed();
        if name == "append" {
            assert_eq!(current.codex.unwrap().coverage.unique, 18002);
        } else {
            assert_eq!(results(current), baseline);
        }
        eprintln!("{name}={duration:?} cold={cold:?} preview={preview_time:?} bytes={size}");
    }
}

// Opt-in only. Exercise the same codecs and live verification without ever
// constructing a disk writer or printing individual sources, IDs, or usage.
#[test]
#[ignore = "requires explicit read-only local log access"]
fn read_only_restart_profile() {
    let Some(home) = std::env::var_os("AUM_READ_ONLY_PROFILE_HOME") else {
        return;
    };
    let home = Path::new(&home);
    let stop = AtomicBool::new(false);
    let cold = Cache::default();
    let start = Instant::now();
    let original = read_batch(&stop, |client| {
        read_with_cache(home, client, &stop, &cold).ok()
    })
    .unwrap();
    let cold_time = start.elapsed();
    let start = Instant::now();
    let mut profiles = BTreeMap::new();
    let mut total = 0;
    let mut count = 0;
    for snapshot in [&original.codex, &original.antigravity_app, &original.kimi]
        .into_iter()
        .flatten()
    {
        let source = snapshot.source.settings().1;
        let entries = cold.current(source).unwrap();
        let data = encode(
            signature(snapshot, &entries).unwrap(),
            snapshot,
            &entries,
            &stop,
        )
        .unwrap();
        total += snapshot.coverage.unique;
        count += entries.len();
        profiles.insert(source, data);
    }
    let encoding = start.elapsed();
    drop(cold);
    let start = Instant::now();
    let prior = read_batch(&stop, |client| {
        let data = profiles.get(&client.settings().1)?;
        let _ = Sha256::digest(data);
        preview(client, data)
    })
    .unwrap();
    let preview_time = start.elapsed();
    assert!(results(prior) == results(original));
    let restart = Cache::default();
    let start = Instant::now();
    let next = read_batch(&stop, |client| {
        let source = client.settings().1;
        let data = profiles.get(&source)?;
        let _ = Sha256::digest(data);
        restart.seed(source, decode(source, data, &stop)?);
        let current = read_with_cache(home, client, &stop, &restart).ok()?;
        let key = signature(&current, restart.current(source)?.as_ref())?;
        if !data.starts_with(&key) {
            let _ = encode(key, &current, restart.current(source)?.as_ref(), &stop)?;
        }
        Some(current)
    })
    .unwrap();
    let restart_time = start.elapsed();
    let projected = profiles.values().map(|data| data.len()).sum::<usize>();
    let reuse = profiles
        .values()
        .map(|data| data[32..].iter().filter(|&&b| b == b'\n').count())
        .sum::<usize>();
    let start = Instant::now();
    let verify = read_batch(&stop, |client| {
        read_with_cache(home, client, &stop, &Cache::default()).ok()
    })
    .unwrap();
    let verify_time = start.elapsed();
    let comparable = |batch: &Overview| {
        [&batch.codex, &batch.kimi, &batch.antigravity_app]
            .into_iter()
            .flatten()
            .map(|s| {
                (
                    s.coverage.unique,
                    s.coverage.lines,
                    s.history.as_ref().map(|h| h.bytes.clone()),
                )
            })
            .collect::<Vec<_>>()
    };
    let stable = comparable(&next) == comparable(&verify);
    let equal = results(next) == results(verify);
    eprintln!(
        "read-only simulation: n={total} cold={cold_time:?} encode={encoding:?} preview={preview_time:?} restart={restart_time:?} retained={reuse}/{count} bytes={projected} verify={verify_time:?} stable_counts={stable} equal={equal}"
    );
}
