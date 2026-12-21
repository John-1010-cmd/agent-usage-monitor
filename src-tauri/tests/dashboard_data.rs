use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    dashboard::{Mode, Page, ReadError, Reply, Request, Source, sample_ledger},
    dashboard_data::DashboardData,
    ledger::{Batch, Candidate, Error, Ledger},
    pricing::Tokens,
};
use rusqlite::{Connection, ErrorCode};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work/native");
        fs::create_dir_all(&root).unwrap();
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!("dashboard-data-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create dashboard fixture: {error}"),
            }
        }
    }

    fn path(&self) -> PathBuf {
        self.0.join("usage.sqlite3")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove isolated dashboard fixture");
    }
}

fn first(mode: Mode, source: Source) -> Request {
    Request {
        mode,
        source,
        page: 1,
        snapshot: None,
    }
}

#[test]
fn isolated_dashboard_has_no_local_store_even_when_replaying_a_sample_snapshot() {
    let data = DashboardData::isolated();
    let sample = view(&data, Mode::Sample, Source::All);
    assert_eq!(sample.summary.records, 4);
    let mut local = first(Mode::Local, Source::All);
    assert!(matches!(
        data.read(&local),
        Ok(Reply::NotInitialized { mode: Mode::Local })
    ));
    assert_eq!(
        data.read_sync_status().unwrap(),
        agent_usage_monitor::dashboard::SyncStatus::NotInitialized
    );
    local.page = 2;
    assert_eq!(data.read(&local).unwrap_err(), ReadError::InvalidRequest);
    local.snapshot = Some(sample.snapshot);
    assert_eq!(data.read(&local).unwrap_err(), ReadError::SnapshotExpired);
}

#[test]
fn missing_local_ledger_is_not_initialized_and_creates_nothing() {
    let fixture = Fixture::new();
    let missing_parent = fixture.0.join("not-created");
    for path in [fixture.path(), missing_parent.join("usage.sqlite3")] {
        let data = DashboardData::new(path.clone());
        let reply = data.read(&first(Mode::Local, Source::All)).unwrap();
        assert!(matches!(reply, Reply::NotInitialized { mode: Mode::Local }));
        assert!(!path.exists());
    }
    assert!(!missing_parent.exists());
    assert!(fs::read_dir(&fixture.0).unwrap().next().is_none());
}

#[test]
fn sync_status_distinguishes_absent_storage_from_history_without_a_successful_sync() {
    let fixture = Fixture::new();
    let data = DashboardData::new(fixture.path());
    let status = || serde_json::to_value(data.read_sync_status().unwrap()).unwrap();
    assert_eq!(status(), serde_json::json!({"status":"notInitialized"}));
    assert!(fs::read_dir(&fixture.0).unwrap().next().is_none());
    Ledger::open(fixture.path())
        .unwrap()
        .commit(Batch {
            source: "kimi",
            stream: "stored",
            from: 0,
            through: 1,
            events: &[local_event()],
            states: &[],
        })
        .unwrap();
    let before = fs::read(fixture.path()).unwrap();
    assert_eq!(
        status(),
        serde_json::json!({"status":"ready", "lastSuccessMs":{
            "kimi":null, "codex":null, "claude":null
        }})
    );
    assert_eq!(view(&data, Mode::Sample, Source::All).summary.records, 4);
    assert_eq!(status()["lastSuccessMs"]["kimi"], serde_json::Value::Null);
    assert_eq!(fs::read(fixture.path()).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn sync_status_reads_only_persisted_source_times_independently_of_frozen_history() {
    use agent_usage_monitor::{
        claude, codex, kimi,
        sync::{SelectedFile, sync_once_with_clock},
    };
    use std::time::{Duration, UNIX_EPOCH};

    let fixture = Fixture::new();
    let data = DashboardData::new(fixture.path());
    let writer = Ledger::open(fixture.path()).unwrap();
    let frozen = view(&data, Mode::Local, Source::Kimi);
    let source = &fixture.0;
    for name in ["wire.jsonl", "rollout.jsonl", "messages.jsonl"] {
        fs::write(source.join(name), "").unwrap();
    }
    let record = |input, ms| {
        let _ = sync_once_with_clock(&writer, &mut [input], || {
            UNIX_EPOCH + Duration::from_millis(ms)
        });
    };
    record(
        SelectedFile::kimi(
            kimi::WireInput {
                sessions_root: source,
                relative_wire: Path::new("wire.jsonl"),
                stream: "sentinel-kimi",
            },
            |_, _| None,
        ),
        0,
    );
    record(
        SelectedFile::claude(
            claude::Input {
                root: source,
                relative_jsonl: Path::new("messages.jsonl"),
                stream: "sentinel-claude",
            },
            |_| None,
        ),
        1_735_775_123_456,
    );
    let status = || serde_json::to_value(data.read_sync_status().unwrap()).unwrap();
    assert_eq!(
        status(),
        serde_json::json!({"status":"ready","lastSuccessMs":{
            "kimi":"0", "codex":null, "claude":"1735775123456"
        }})
    );
    record(
        SelectedFile::codex(
            codex::Input {
                root: source,
                relative_jsonl: Path::new("rollout.jsonl"),
                stream: "sentinel-codex",
            },
            |_| None,
        ),
        1_735_689_600_000,
    );
    drop(writer);
    for name in ["wire.jsonl", "rollout.jsonl", "messages.jsonl"] {
        fs::remove_file(source.join(name)).unwrap();
    }
    let before = fs::read(fixture.path()).unwrap();
    assert_eq!(
        status(),
        serde_json::json!({"status":"ready","lastSuccessMs":{
            "kimi":"0", "codex":"1735689600000", "claude":"1735775123456"
        }})
    );
    let request = Request {
        snapshot: Some(frozen.snapshot.clone()),
        ..first(Mode::Local, Source::Kimi)
    };
    let Reply::Ready { data: replayed, .. } = data.read(&request).unwrap() else {
        panic!("lost history")
    };
    assert_eq!(replayed, frozen);
    assert_eq!(fs::read(fixture.path()).unwrap(), before);
    assert_eq!(fs::read_dir(source).unwrap().count(), 1);
}

#[test]
fn removing_the_local_ledger_invalidates_a_saved_view_instead_of_reporting_first_launch() {
    let fixture = Fixture::new();
    let path = fixture.path();
    drop(Ledger::open(&path).unwrap());
    let data = DashboardData::new(path.clone());
    let page = view(&data, Mode::Local, Source::All);
    fs::remove_file(&path).unwrap();
    let frozen = Request {
        snapshot: Some(page.snapshot),
        ..first(Mode::Local, Source::All)
    };
    assert_eq!(data.read(&frozen).unwrap_err(), ReadError::SnapshotExpired);
    assert_eq!(
        data.read_sync_status().unwrap(),
        agent_usage_monitor::dashboard::SyncStatus::NotInitialized
    );
    assert!(!path.exists());
}

#[test]
fn foreign_sqlite_and_newer_app_schema_are_rejected_without_mutation() {
    for newer in [false, true] {
        let fixture = Fixture::new();
        let path = fixture.path();
        if newer {
            Ledger::open(&path).unwrap();
        }
        let db = Connection::open(&path).unwrap();
        if newer {
            let version: i32 = db
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .unwrap();
            db.pragma_update(None, "user_version", version + 1).unwrap();
        } else {
            db.execute_batch("CREATE TABLE foreign_data (value TEXT)")
                .unwrap();
        }
        drop(db);
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            Ledger::open_dashboard_readonly(&path),
            Err(ReadError::IncompatibleSchema)
        ));
        assert_eq!(
            DashboardData::new(path.clone())
                .read(&first(Mode::Local, Source::All))
                .unwrap_err(),
            ReadError::IncompatibleSchema
        );
        assert_eq!(
            DashboardData::new(path.clone())
                .read_sync_status()
                .unwrap_err(),
            ReadError::IncompatibleSchema
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn corrupt_and_non_regular_files_are_unavailable_not_uninitialized() {
    let fixture = Fixture::new();
    let corrupt = fixture.path();
    let contents = b"not an SQLite database";
    fs::write(&corrupt, contents).unwrap();
    let directory = fixture.0.join("directory");
    fs::create_dir(&directory).unwrap();

    let paths = [corrupt.clone(), directory];
    #[cfg(unix)]
    let paths = {
        let real_ledger = fixture.0.join("real.sqlite3");
        Ledger::open(&real_ledger).unwrap();
        let symlink = fixture.0.join("linked.sqlite3");
        std::os::unix::fs::symlink(real_ledger, &symlink).unwrap();
        let dangling = fixture.0.join("dangling.sqlite3");
        std::os::unix::fs::symlink(fixture.0.join("missing.sqlite3"), &dangling).unwrap();
        paths.into_iter().chain([symlink, dangling])
    };
    for path in paths {
        assert!(matches!(
            Ledger::open_dashboard_readonly(&path),
            Err(ReadError::LedgerUnavailable)
        ));
        assert_eq!(
            DashboardData::new(path.clone())
                .read_sync_status()
                .unwrap_err(),
            ReadError::LedgerUnavailable
        );
        assert_eq!(
            DashboardData::new(path)
                .read(&first(Mode::Local, Source::All))
                .unwrap_err(),
            ReadError::LedgerUnavailable
        );
    }
    assert_eq!(fs::read(corrupt).unwrap(), contents);
}

fn local_event() -> Candidate {
    Candidate {
        key: "local-fixture-event".into(),
        revision: 1,
        occurred_at_ms: Some(1_735_698_600_000),
        session: Some("local-fixture-session".into()),
        raw_model: Some("local-fixture-model".into()),
        tokens: Tokens {
            new_input: Some(17),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(6),
            ..Tokens::default()
        },
        ..Candidate::default()
    }
}

#[test]
fn read_only_handle_sees_uncheckpointed_wal_and_cannot_write() {
    let fixture = Fixture::new();
    let path = fixture.path();
    Ledger::open(&path).unwrap();
    let wal_keeper = Connection::open(&path).unwrap();
    let journal_mode: String = wal_keeper
        .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
        .unwrap();
    assert_eq!(journal_mode, "wal");
    let database = fs::read(&path).unwrap();
    let writer = Ledger::open(&path).unwrap();
    writer
        .commit(Batch {
            source: "kimi",
            stream: "fixture-wal",
            from: 0,
            through: 1,
            events: &[local_event()],
            states: &[],
        })
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), database);
    let wal_path = fixture.0.join("usage.sqlite3-wal");
    let wal = fs::read(&wal_path).unwrap();
    assert!(!wal.is_empty());

    let reader = Ledger::open_dashboard_readonly(&path).unwrap().unwrap();
    let row = reader.get("kimi", "local-fixture-event").unwrap().unwrap();
    assert_eq!(row.tokens.output, Some(6));
    let write = reader.commit(Batch {
        source: "kimi",
        stream: "fixture-wal",
        from: 1,
        through: 2,
        events: &[],
        states: &[],
    });
    assert!(matches!(
        write,
        Err(Error::Sqlite(error)) if error.sqlite_error_code() == Some(ErrorCode::ReadOnly)
    ));
    drop(reader);
    assert_eq!(fs::read(&path).unwrap(), database);
    assert_eq!(fs::read(&wal_path).unwrap(), wal);
}

#[test]
fn sample_ledger_preserves_booked_evidence_and_prices() {
    let ledger = sample_ledger().unwrap();
    let rows = ledger
        .events_between(1_735_689_600_000, 1_735_689_840_000)
        .unwrap();
    let [d, c, b, a] = rows.as_slice() else {
        panic!("expected four synthetic rows, got {}", rows.len());
    };
    assert_eq!(
        [d, c, b, a].map(|row| row.occurred_at_ms.unwrap()),
        [
            1_735_689_780_000,
            1_735_689_720_000,
            1_735_689_660_000,
            1_735_689_600_000
        ]
    );
    assert_eq!(a.tokens.new_input, Some(100));
    assert_eq!(a.charge.as_ref().unwrap().total, "0.000605");
    assert_eq!(b.tokens.total_input, None);
    assert_eq!(b.tokens.cache_read, Some(8));
    assert_eq!(b.charge.as_ref().unwrap().total, "0.0000016");
    assert_eq!(c.tokens.total_input, Some(550));
    assert_eq!(c.tokens.new_input, None);
    assert_eq!(c.tokens.cache_read, None);
    assert_eq!(c.tokens.cache_write, None);
    assert!(c.charge.is_none());
    assert_eq!(d.tokens.total_input, None);
    assert_eq!(d.tokens.output, Some(1));
    assert!(d.charge.is_none());
}

fn view(data: &DashboardData, mode: Mode, source: Source) -> Page {
    let Reply::Ready {
        mode: actual_mode,
        data: page,
    } = data.read(&first(mode, source)).unwrap()
    else {
        panic!("expected a ready dashboard for {mode:?}");
    };
    assert_eq!(actual_mode, mode);
    assert_eq!(page.snapshot.mode, mode);
    assert_eq!(page.snapshot.source, source);
    page
}

#[test]
fn existing_empty_app_ledger_is_ready_without_rows() {
    let fixture = Fixture::new();
    let path = fixture.path();
    Ledger::open(&path).unwrap();
    let before = fs::read(&path).unwrap();
    let page = view(&DashboardData::new(path.clone()), Mode::Local, Source::All);
    assert_eq!(page.summary.records, 0);
    assert_eq!(page.summary.known_tokens, "0");
    assert_eq!(page.summary.incomplete_token_records, 0);
    assert_eq!(page.summary.known_cost_usd, None);
    assert_eq!(page.summary.priced_records, 0);
    assert!(page.rows.is_empty());
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn sample_filters_and_return_to_local_keep_the_original_ledger() {
    let fixture = Fixture::new();
    let path = fixture.path();
    Ledger::open(&path)
        .unwrap()
        .commit(Batch {
            source: "kimi",
            stream: "fixture-local",
            from: 0,
            through: 1,
            events: &[local_event()],
            states: &[],
        })
        .unwrap();
    let before = fs::read(&path).unwrap();
    let data = DashboardData::new(path.clone());
    let local = view(&data, Mode::Local, Source::All);
    assert_eq!(local.summary.records, 1);
    assert_eq!(local.summary.known_tokens, "23");
    assert_eq!(
        local.rows[0].raw_model.as_deref(),
        Some("local-fixture-model")
    );

    for (source, models, known_tokens, incomplete, cost, priced) in [
        (
            Source::All,
            &[
                "sample-codex-output",
                "sample-codex",
                "sample-kimi-cache",
                "sample-kimi",
            ][..],
            "1149",
            1,
            Some("0.0006066"),
            2,
        ),
        (
            Source::Kimi,
            &["sample-kimi-cache", "sample-kimi"][..],
            "578",
            0,
            Some("0.0006066"),
            2,
        ),
        (
            Source::Codex,
            &["sample-codex-output", "sample-codex"][..],
            "571",
            1,
            None,
            0,
        ),
    ] {
        let sample = view(&data, Mode::Sample, source);
        assert_eq!(sample.summary.records as usize, models.len());
        assert_eq!(sample.summary.known_tokens, known_tokens);
        assert_eq!(sample.summary.incomplete_token_records, incomplete);
        assert_eq!(sample.summary.known_cost_usd.as_deref(), cost);
        assert_eq!(sample.summary.priced_records, priced);
        assert_eq!(
            sample
                .rows
                .iter()
                .map(|row| row.raw_model.as_deref().unwrap())
                .collect::<Vec<_>>(),
            models
        );
    }
    assert_eq!(view(&data, Mode::Local, Source::All), local);
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn sample_is_available_even_if_local_cannot_be_opened() {
    let fixture = Fixture::new();
    let path = fixture.path();
    fs::create_dir(&path).unwrap();
    let data = DashboardData::new(path.clone());
    assert_eq!(view(&data, Mode::Sample, Source::All).summary.records, 4);
    assert_eq!(
        data.read(&first(Mode::Local, Source::All)).unwrap_err(),
        ReadError::LedgerUnavailable
    );
    assert!(fs::read_dir(&path).unwrap().next().is_none());
}

#[test]
fn invalid_page_is_rejected_even_when_the_local_ledger_is_missing() {
    let fixture = Fixture::new();
    let data = DashboardData::new(fixture.path());
    for page in [0, 2] {
        let request = Request {
            page,
            ..first(Mode::Local, Source::All)
        };
        assert_eq!(data.read(&request).unwrap_err(), ReadError::InvalidRequest);
    }
    assert!(fs::read_dir(&fixture.0).unwrap().next().is_none());
}
