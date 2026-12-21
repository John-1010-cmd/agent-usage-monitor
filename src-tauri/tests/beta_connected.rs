#![cfg(all(debug_assertions, target_os = "macos"))]

//! Test the command boundary through the real serialized debug runtime. The
//! harness process never changes its environment or opens a client session.
use agent_usage_monitor::{
    alpha::{AlphaHome, Runtime},
    dashboard::ReadError,
    monitor::Phase,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, DirBuilder},
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

const WORKER: &str = "AUM_CONNECTED_TEST_CHILD";
const STATUS: &str = "beta_status";
const CONTROL: &str = "beta_control_collection";
const CANCEL: &str = "beta_cancel_operation";
const READ: &str = "beta_authorize_read";
const FOLLOW: &str = "beta_authorize_follow";
const PREVIEW: &str = "beta_preview_import";
const CONFIRM: &str = "beta_confirm_import";
const RECEIPT: &str = "beta_read_receipt";
const IDE: &str = "antigravity-ide/brain/demo-session/.system_generated/logs/transcript.jsonl";

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let work = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work");
        fs::create_dir_all(&work).unwrap();
        assert!(work.symlink_metadata().unwrap().is_dir());
        let root = loop {
            let path = work.join(format!(
                "alpha-connected-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break path,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create connected fixture: {e}"),
            }
        };
        let home = Self(root);
        for directory in [
            "home",
            "tmp",
            "data/beta",
            "kimi/sessions",
            "codex/sessions",
            "antigravity-ide/brain/demo-session/.system_generated/logs",
        ] {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(home.0.join(directory))
                .unwrap();
        }
        let line = include_str!("fixtures/antigravity/ide.jsonl")
            .split_inclusive('\n')
            .next()
            .unwrap();
        fs::write(home.0.join(IDE), line).unwrap();
        home
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn isolated(interactive: bool, run: impl FnOnce(&Runtime)) {
    let test = thread::current();
    let name = test.name().unwrap();
    if env::var(WORKER).as_deref() == Ok(name) {
        let root = env::current_dir().unwrap();
        assert!(
            root.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("alpha-connected-")
        );
        let home = root.join("home");
        let claimed = AlphaHome::claim(&root, &home, &home, &root.join("tmp")).unwrap();
        let runtime =
            Runtime::start(claimed, || 1_735_689_604_000, Duration::from_secs(60)).unwrap();
        assert_eq!(runtime.interactive(), interactive);
        run(&runtime);
        runtime.stop();
        assert!(runtime.beta_command(STATUS, json!({})).is_err());
        return;
    }
    let home = Home::new();
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args(["--exact", name, "--test-threads=1", "--nocapture"])
        .current_dir(&home.0)
        .env_clear()
        .env(WORKER, name)
        .env("HOME", home.0.join("home"))
        .env("CFFIXED_USER_HOME", home.0.join("home"))
        .env("TMPDIR", home.0.join("tmp"))
        .stdin(Stdio::null());
    if interactive {
        cmd.env("AUM_SYNTHETIC_BETA", "interactive-initialize");
    }
    let mut child = cmd.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("connected runtime test timed out");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn op(n: u32) -> String {
    format!("{n:032x}")
}
fn auth(app: &Runtime, n: u32) -> Value {
    let state = call(app, STATUS, json!({}));
    json!({"generation":state["generation"],"source":"antigravity_ide","version":"synthetic-v1","scope":"current","authorize":true,"operation":op(n)})
}
fn call(runtime: &Runtime, command: &str, request: Value) -> Value {
    runtime.beta_command(command, request).unwrap()
}
fn preview(read: &Value, n: u32) -> Value {
    json!({"grant":read["id"],"index":1,"operation":op(n)})
}
fn confirm(plan: &Value, n: u32) -> Value {
    json!({"token":plan["token"],"authorize":true,"operation":op(n)})
}
fn receipt_lookup(runtime: &Runtime, plan: &Value) -> Value {
    call(runtime, RECEIPT, json!({"token":plan["token"]}))
}
fn maintenance(runtime: &Runtime, kind: &str, command: &str) {
    let plan = call(runtime, "beta_prepare_maintenance", json!({"kind":kind}));
    let result = call(
        runtime,
        command,
        json!({"token":plan["token"],"authorize":true}),
    );
    assert_eq!(result["status"], "completed", "{kind}");
}

#[test]
fn ordinary_runtime_has_no_interactive_beta_capabilities() {
    isolated(false, |app| {
        for (command, args) in [
            (STATUS, json!({})),
            (READ, json!({"operation":op(1)})),
            (CANCEL, json!({"operation":op(1)})),
            (CONTROL, json!({"action":"pause"})),
            ("beta_prepare_maintenance", json!({"kind":"backup"})),
        ] {
            assert_eq!(
                app.beta_command(command, args),
                Err(ReadError::LedgerUnavailable)
            );
        }
        assert!(!app.collection_paused());
        assert!(app.beta_sync_status().is_err());
        assert!(!Path::new("data/beta/local-data").exists());
    });
}

#[test]
fn runtime_strictly_validates_requests_operations_and_scope() {
    isolated(true, |app| {
        let status = call(app, STATUS, json!({}));
        assert_eq!(status["clients"].as_array().unwrap().len(), 4);
        assert_eq!(status["following"], json!([]));
        for (command, request) in [
            (STATUS, json!([])),
            (STATUS, json!({"operation":op(1)})),
            (READ, json!([])),
            (CONTROL, json!({"action":"pause","path":"unused"})),
            (CONTROL, json!({"action":"stop","source":"claude"})),
            (CANCEL, json!({"operation":op(1),"source":"kimi"})),
            (
                "beta_prepare_maintenance",
                json!({"kind":"restore","path":"unused"}),
            ),
            ("beta_unknown", json!({})),
        ] {
            assert_eq!(
                app.beta_command(command, request),
                Err(ReadError::InvalidRequest)
            );
        }
        assert!(!app.collection_paused());
        for invalid in [
            json!(null),
            json!(0),
            json!(""),
            json!("A".repeat(32)),
            json!("0".repeat(31)),
            json!("0".repeat(33)),
            json!(["a"]),
        ] {
            let mut request = auth(app, 1);
            request["operation"] = invalid;
            assert_eq!(
                app.beta_command(READ, request),
                Err(ReadError::InvalidRequest)
            );
        }
        let mut missing = auth(app, 2);
        missing.as_object_mut().unwrap().remove("operation");
        assert_eq!(
            app.beta_command(READ, missing),
            Err(ReadError::InvalidRequest)
        );
        let mut unbound = auth(app, 3);
        unbound.as_object_mut().unwrap().remove("generation");
        assert!(app.beta_command(READ, unbound).is_err());
        let mut injected = auth(app, 3);
        injected["root"] = json!("../other");
        assert_eq!(
            app.beta_command(READ, injected),
            Err(ReadError::InvalidRequest)
        );
        assert_eq!(call(app, CANCEL, json!({"operation":op(3)})), false);
        let read = call(app, READ, auth(app, 4));
        let mut altered = preview(&read, 5);
        altered["path"] = json!(IDE);
        assert_eq!(
            app.beta_command(PREVIEW, altered),
            Err(ReadError::InvalidRequest)
        );
        let plan = call(app, PREVIEW, preview(&read, 6));
        assert_eq!(
            call(app, "beta_cancel_import", json!({"token":plan["token"]}))["kind"],
            "cancelled"
        );
        assert!(app.beta_command(CONFIRM, confirm(&plan, 7)).is_err());
        assert_eq!(receipt_lookup(app, &plan)["kind"], "cancelled");
    });
}

#[test]
fn queued_cancellations_are_visible_before_the_worker_starts() {
    isolated(true, |app| {
        let request = auth(app, 8);
        let queued = app.queue_beta(READ, request.clone()).unwrap();
        assert!(app.queue_beta(READ, request.clone()).is_err());
        assert_eq!(call(app, CANCEL, json!({"operation":op(8)})), true);
        assert!(queued(app).is_err());
        let abandoned = app.queue_beta(READ, request.clone()).unwrap();
        drop(abandoned);
        assert_eq!(call(app, CANCEL, json!({"operation":op(8)})), false);
        assert!(app.beta_command(READ, request).is_ok());
    });
}

#[test]
fn cancellation_reaches_the_busy_writer_and_allows_an_explicit_retry() {
    isolated(true, |app| {
        let read = call(app, READ, auth(app, 1));
        let plan = call(app, PREVIEW, preview(&read, 2));
        // Hold a shared read transaction. The exclusive confirmation cannot
        // finish until released, so no timing-dependent sleep is necessary.
        let reader = Connection::open_with_flags(
            app.ledger_path().unwrap(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let _: i64 = reader
            .query_row("SELECT count(*) FROM usage_events", [], |row| row.get(0))
            .unwrap();
        let receipt = thread::scope(|scope| {
            let worker = scope.spawn(|| app.beta_command(CONFIRM, confirm(&plan, 3)));
            let deadline = Instant::now() + Duration::from_secs(3);
            let signalled = loop {
                if call(app, CANCEL, json!({"operation":op(3)})) == true {
                    break true;
                }
                if worker.is_finished() || Instant::now() >= deadline {
                    break false;
                }
                thread::yield_now();
            };
            reader.execute_batch("ROLLBACK").unwrap();
            assert!(signalled);
            worker.join().unwrap().unwrap()
        });
        drop(reader);
        assert_eq!(receipt["kind"], "cancelled");
        assert_eq!(receipt_lookup(app, &plan), receipt);
        assert_eq!(call(app, CANCEL, json!({"operation":op(3)})), false);
        let retry = call(app, PREVIEW, preview(&read, 4));
        assert_eq!(retry["added"], 1);
        assert_eq!(call(app, CONFIRM, confirm(&retry, 5))["kind"], "committed");
    });
}

#[test]
fn pause_resume_and_activation_retire_the_previous_generation() {
    isolated(true, |app| {
        assert_eq!(
            call(app, CONTROL, json!({"action":"pause"}))["paused"],
            true
        );
        assert!(app.collection().unwrap().paused);
        assert_eq!(
            call(app, CONTROL, json!({"action":"resume"}))["paused"],
            false
        );
        assert!(!app.collection().unwrap().paused);
        call(app, CONTROL, json!({"action":"pause"}));
        let initial = call(app, STATUS, json!({}));
        let path = app.ledger_path().unwrap();
        maintenance(app, "backup", "beta_backup");
        let read = call(app, READ, auth(app, 1));
        let first = call(app, PREVIEW, preview(&read, 2));
        assert_eq!(call(app, CONFIRM, confirm(&first, 3))["kind"], "committed");
        call(app, FOLLOW, auth(app, 4));
        assert_eq!(
            call(app, STATUS, json!({}))["following"],
            json!(["antigravity_ide"])
        );
        let stale_request = auth(app, 31);
        let previous = call(app, READ, auth(app, 5));
        let pending = call(app, PREVIEW, preview(&previous, 6));
        assert_eq!(pending["added"], 0);
        maintenance(app, "restore", "beta_restore");
        let active = call(app, STATUS, json!({}));
        assert_ne!(initial["generation"], active["generation"]);
        assert_ne!(path, app.ledger_path().unwrap());
        assert_eq!(active["paused"], true);
        assert_eq!(active["following"], json!([]));
        assert!(
            app.collection()
                .unwrap()
                .sources
                .iter()
                .all(|s| s.phase == Phase::Idle)
        );
        assert!(app.beta_command(READ, stale_request.clone()).is_err());
        assert!(app.beta_command(FOLLOW, stale_request).is_err());
        assert!(app.beta_command(CONFIRM, confirm(&pending, 7)).is_err());
        assert!(app.beta_command(PREVIEW, preview(&previous, 8)).is_err());
        assert!(receipt_lookup(app, &first).is_null());
        assert!(app.beta_command(FOLLOW, auth(app, 9)).is_err());
        let fresh = call(app, READ, auth(app, 10));
        let reviewed = call(app, PREVIEW, preview(&fresh, 11));
        assert_eq!(reviewed["added"], 1);
    });
}
