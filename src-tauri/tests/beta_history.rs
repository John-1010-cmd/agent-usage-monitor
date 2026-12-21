#![cfg(all(debug_assertions, target_os = "macos"))]

use agent_usage_monitor::{
    beta::{Error, Session, Start, history::Service},
    catalog::Catalog,
    monitor::Tool,
    sync::Source,
};
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

const KIMI: &str = "kimi/sessions/wm_demo/session_A/agents/primary/wire.jsonl";
const IDE: &str = "antigravity-ide/brain/demo-session/.system_generated/logs/transcript.jsonl";
const APP: &str = "antigravity/brain/demo-session/.system_generated/logs/transcript.jsonl";
const CODEX: &str = "codex/sessions/2025/01/01/rollout-demo.jsonl";
const SECOND: &str = concat!(
    r#"{"type":"aum.antigravity.response.v1","source":"antigravity_ide","conversationId":"demo-session","responseId":"demo-second","#,
    r#""timestamp":"2025-01-01T00:00:00.300Z","modelName":"gemini-example","usage":{"output":5},"content":"SENTINEL","toolArguments":{"sample":"SENTINEL"}}"#,
    "\n"
);
const READ: &str = "beta_authorize_read";
const FOLLOW: &str = "beta_authorize_follow";
const COMMIT: &str = "beta_confirm_import";
const PREVIEW: &str = "beta_preview_import";
const RECEIPT: &str = "beta_read_receipt";

struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let work = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work");
        fs::create_dir_all(&work).unwrap();
        assert!(work.symlink_metadata().unwrap().is_dir());
        loop {
            let root = work.join(format!(
                "alpha-history-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => {
                    DirBuilder::new()
                        .mode(0o700)
                        .recursive(true)
                        .create(root.join("data/beta"))
                        .unwrap();
                    return Self(root);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create history fixture: {e}"),
            }
        }
    }

    fn open(&self, start: Start) -> Session {
        Session::open(
            &self.0.join("data/beta"),
            start,
            &Catalog {
                version: "beta-synthetic-v1".into(),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn put(&self, name: &str, bytes: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    fn ide(&self) {
        self.put(
            IDE,
            include_str!("fixtures/antigravity/ide.jsonl")
                .split_inclusive('\n')
                .next()
                .unwrap(),
        );
    }
    fn append(&self) {
        OpenOptions::new()
            .append(true)
            .open(self.0.join(IDE))
            .unwrap()
            .write_all(SECOND.as_bytes())
            .unwrap();
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn grant(source: &str) -> Value {
    let scope = if source == "codex" {
        "currentAndArchive"
    } else {
        "current"
    };
    json!({"source":source,"version":"synthetic-v1","scope":scope,"authorize":true})
}

fn call(service: &mut Service, session: &Session, command: &str, request: Value) -> Value {
    service
        .handle(session, command, request, &AtomicBool::new(false))
        .unwrap()
}

fn plan(service: &mut Service, session: &Session, source: &str) -> Value {
    let read = call(service, session, READ, grant(source));
    assert_eq!(read["groups"], 1);
    let preview = call(
        service,
        session,
        PREVIEW,
        json!({"grant":read["id"],"index":1}),
    );
    assert_eq!(preview["grant"], read["id"]);
    assert_eq!(preview["kind"], "historyPreview");
    assert_eq!(preview["index"], 1);
    assert_eq!(preview["token"].as_str().unwrap().len(), 32);
    assert!(preview["expiresAt"].as_u64() <= read["expiresAt"].as_u64());
    preview
}
fn commit(plan: &Value) -> Value {
    json!({"token":plan["token"],"authorize":true})
}
fn lookup(plan: &Value) -> Value {
    json!({"token":plan["token"]})
}

#[test]
fn approved_source_only_and_no_ambient_follow_or_replayed_confirmation() {
    fn send<T: Send>() {}
    send::<Service>();
    let run = Run::new();
    run.ide();
    // The other clients are absent. A single-source grant must never enumerate them.
    let session = run.open(Start::Initialize);
    let mut service = Service::new(&run.0);
    let cancel = AtomicBool::new(false);
    assert_eq!(service.clients().as_array().unwrap().len(), 4);
    assert!(!service.following());
    assert!(service.poll(&session, &cancel).unwrap().is_empty());
    assert!(
        service
            .handle(&session, FOLLOW, grant("antigravity_ide"), &cancel)
            .is_err()
    );
    let preview = plan(&mut service, &session, "antigravity_ide");
    assert_eq!(preview["added"], 1);
    assert!(call(&mut service, &session, RECEIPT, lookup(&preview)).is_null());
    let receipt = call(&mut service, &session, COMMIT, commit(&preview));
    assert_eq!(receipt["kind"], "committed");
    assert_eq!(receipt["added"], 1);
    assert_eq!(
        call(&mut service, &session, RECEIPT, lookup(&preview)),
        receipt
    );
    assert!(
        service
            .handle(&session, COMMIT, commit(&preview), &cancel)
            .is_err()
    );
    assert!(!service.following());
    assert_eq!(
        session
            .store()
            .ledger()
            .unwrap()
            .last_sync_success_ms(Source::AntigravityIde)
            .unwrap(),
        None
    );
    let follow = call(&mut service, &session, FOLLOW, grant("antigravity_ide"));
    assert_eq!(follow["kind"], "following");
    assert_eq!(service.following_sources(), [Source::AntigravityIde]);
    run.append();
    let state = service.poll(&session, &cancel).unwrap();
    assert_eq!(state.len(), 1);
    assert_eq!(state[0].source, Tool::AntigravityIde);
    assert_eq!(state[0].lines, "1");
    assert!(state[0].last_success_ms.is_some());
    assert_eq!(service.poll(&session, &cancel).unwrap()[0].lines, "0");
    service.stop_following(Source::AntigravityIde);
    assert!(!service.following());
    assert_eq!(
        call(&mut service, &session, RECEIPT, lookup(&preview)),
        receipt
    );
    drop(session);
    let reopened = run.open(Start::Existing);
    assert!(
        service
            .handle(&reopened, RECEIPT, lookup(&preview), &cancel)
            .is_err()
    );
    let mut fresh = Service::new(&run.0);
    assert!(!fresh.following());
    assert!(call(&mut fresh, &reopened, RECEIPT, lookup(&preview)).is_null());
    call(&mut fresh, &reopened, FOLLOW, grant("antigravity_ide"));
    assert_eq!(fresh.poll(&reopened, &cancel).unwrap()[0].lines, "0");
}

#[test]
fn exact_requests_reject_fake_clients_paths_and_wrong_group_indices() {
    let run = Run::new();
    let session = run.open(Start::Initialize);
    let cancel = AtomicBool::new(false);
    let mut service = Service::new(&run.0);
    let mut invalid = Service::new(&run.0.join("nested"));
    assert_eq!(invalid.clients(), json!([]));
    assert_eq!(
        invalid.handle(&session, READ, grant("kimi"), &cancel),
        Err(Error::Denied)
    );
    for (key, value) in [
        ("version", json!("1.7.1")),
        ("scope", json!("selected")),
        ("source", json!("antigravity_cli")),
        ("source", json!("claude")),
        ("path", json!("wire.jsonl")),
        ("authorize", json!(false)),
    ] {
        let mut request = grant("kimi");
        request[key] = value;
        assert_eq!(
            service.handle(&session, READ, request, &cancel),
            Err(Error::Denied)
        );
    }
    run.put(
        KIMI,
        include_str!("fixtures/ac1-01/wire.jsonl")
            .split_inclusive('\n')
            .nth(1)
            .unwrap(),
    );
    let read = call(&mut service, &session, READ, grant("kimi"));
    assert_eq!(
        service.handle(
            &session,
            READ,
            json!(["kimi", "synthetic-v1", "current", true]),
            &cancel
        ),
        Err(Error::Denied)
    );
    assert_eq!(
        service.handle(&session, PREVIEW, json!([read["id"], 1]), &cancel),
        Err(Error::Denied)
    );
    for index in [0, 2] {
        assert!(
            service
                .handle(
                    &session,
                    PREVIEW,
                    json!({"grant":read["id"],"index":index}),
                    &cancel
                )
                .is_err()
        );
    }
    let first = plan(&mut service, &session, "kimi");
    let second = plan(&mut service, &session, "kimi");
    assert!(
        service
            .handle(&session, COMMIT, commit(&first), &cancel)
            .is_err()
    );
    let mut modified = commit(&second);
    modified["added"] = json!(27);
    assert_eq!(
        service.handle(&session, COMMIT, modified, &cancel),
        Err(Error::Denied)
    );
    let reply = call(
        &mut service,
        &session,
        "beta_cancel_import",
        lookup(&second),
    );
    assert_eq!(reply["kind"], "cancelled");
    assert!(
        service
            .handle(&session, COMMIT, commit(&second), &cancel)
            .is_err()
    );
    assert_eq!(
        call(&mut service, &session, RECEIPT, lookup(&second)),
        reply
    );
    let retry = plan(&mut service, &session, "kimi");
    let late = service
        .handle(&session, COMMIT, commit(&retry), &AtomicBool::new(true))
        .unwrap();
    assert_eq!(late["kind"], "cancelled");
    assert_eq!(call(&mut service, &session, RECEIPT, lookup(&retry)), late);
    assert_eq!(plan(&mut service, &session, "kimi")["added"], 1);
}

#[test]
fn denied_if_identical_generation_replaced_data_appended_or_catalog_changed() {
    let run = Run::new();
    run.ide();
    let session = run.open(Start::Initialize);
    let mut service = Service::new(&run.0);
    let preview = plan(&mut service, &session, "antigravity_ide");
    fs::rename(run.0.join(IDE), run.0.join("old")).unwrap();
    run.ide();
    assert_eq!(
        call(&mut service, &session, COMMIT, commit(&preview))["kind"],
        "denied"
    );
    let retry = plan(&mut service, &session, "antigravity_ide");
    run.append();
    assert_eq!(
        call(&mut service, &session, COMMIT, commit(&retry))["kind"],
        "denied"
    );
    let both = plan(&mut service, &session, "antigravity_ide");
    assert_eq!(both["added"], 2);
    session
        .store()
        .ledger()
        .unwrap()
        .activate_catalog(&Catalog {
            version: "changed-snapshot".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        call(&mut service, &session, COMMIT, commit(&both))["kind"],
        "denied"
    );
    assert_eq!(
        call(&mut service, &session, RECEIPT, lookup(&both))["kind"],
        "denied"
    );
}

#[test]
fn independent_grants_and_group_confirmations_cover_all_fixed_clients() {
    let run = Run::new();
    run.ide();
    run.put(
        APP,
        include_str!("fixtures/antigravity/app.jsonl")
            .split_inclusive('\n')
            .next()
            .unwrap(),
    );
    run.put(
        KIMI,
        include_str!("fixtures/ac1-01/wire.jsonl")
            .split_inclusive('\n')
            .nth(1)
            .unwrap(),
    );
    let mut rows = include_str!("fixtures/ac1-01/rollout.jsonl").split_inclusive('\n');
    run.put(
        CODEX,
        &(rows.next().unwrap().to_owned() + rows.nth(1).unwrap()),
    );
    let session = run.open(Start::Initialize);
    let mut service = Service::new(&run.0);
    let mut grants = vec![];
    for name in ["kimi", "codex", "antigravity_app", "antigravity_ide"] {
        grants.push(call(&mut service, &session, READ, grant(name)));
    }
    for read in grants {
        let review = call(
            &mut service,
            &session,
            PREVIEW,
            json!({"grant":read["id"],"index":1}),
        );
        assert_eq!(review["added"], 1);
        assert_eq!(
            call(&mut service, &session, COMMIT, commit(&review))["kind"],
            "committed"
        );
    }
    call(&mut service, &session, FOLLOW, grant("kimi"));
    call(&mut service, &session, FOLLOW, grant("antigravity_app"));
    let review = plan(&mut service, &session, "codex");
    assert_eq!(review["added"], 0);
    assert!(service.pending());
    assert!(
        service
            .poll(&session, &AtomicBool::new(false))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        call(&mut service, &session, COMMIT, commit(&review))["kind"],
        "committed"
    );
    assert!(!service.pending());
    service.stop_following(Source::Kimi);
    assert_eq!(service.following_sources(), [Source::AntigravityApp]);
    fs::create_dir_all(run.0.join("codex/archived_sessions")).unwrap();
    symlink(
        run.0.join(CODEX),
        run.0.join("codex/archived_sessions/rollout-extra.jsonl"),
    )
    .unwrap();
    assert!(
        service
            .handle(&session, READ, grant("codex"), &AtomicBool::new(false))
            .is_err()
    );
}

#[test]
fn a_missing_kimi_home_does_not_starve_a_separately_authorized_ide_append() {
    use agent_usage_monitor::monitor::{Phase, Problem};
    let run = Run::new();
    run.put(
        KIMI,
        include_str!("fixtures/ac1-01/wire.jsonl")
            .split_inclusive('\n')
            .nth(1)
            .unwrap(),
    );
    run.ide();
    let session = run.open(Start::Initialize);
    let mut service = Service::new(&run.0);
    let cancel = AtomicBool::new(false);
    for name in ["kimi", "antigravity_ide"] {
        let review = plan(&mut service, &session, name);
        assert_eq!(
            call(&mut service, &session, COMMIT, commit(&review))["kind"],
            "committed"
        );
        call(&mut service, &session, FOLLOW, grant(name));
    }
    let first = service.poll(&session, &cancel).unwrap();
    let previous = first
        .iter()
        .find(|s| s.source == Tool::Kimi)
        .unwrap()
        .last_success_ms;
    assert!(previous.is_some());
    let review = plan(&mut service, &session, "kimi");
    assert!(service.pending());
    run.append();
    assert!(service.poll(&session, &cancel).unwrap().is_empty());
    let cancelled = call(
        &mut service,
        &session,
        "beta_cancel_import",
        lookup(&review),
    );
    assert_eq!(cancelled["kind"], "cancelled");
    assert!(!service.pending());

    fs::rename(run.0.join("kimi"), run.0.join("unavailable")).unwrap();
    let states = service.poll(&session, &cancel).unwrap();
    assert_eq!(states.len(), 2);
    let failed = states.iter().find(|s| s.source == Tool::Kimi).unwrap();
    assert_eq!(failed.phase, Phase::Failed);
    assert_eq!(failed.problem, Some(Problem::NotFound));
    assert_eq!(failed.last_success_ms, previous);
    let ide = states
        .iter()
        .find(|s| s.source == Tool::AntigravityIde)
        .unwrap();
    assert_eq!(ide.phase, Phase::Following);
    assert_eq!(ide.lines, "1");
    assert!(ide.last_success_ms.is_some());
    let again = service.poll(&session, &cancel).unwrap();
    assert_eq!(
        again
            .iter()
            .find(|s| s.source == Tool::AntigravityIde)
            .unwrap()
            .lines,
        "0"
    );
}

#[test]
fn one_codex_grant_orders_current_and_archive_and_advances_only_on_commit() {
    let run = Run::new();
    let mut rows = include_str!("fixtures/ac1-01/rollout.jsonl").split_inclusive('\n');
    let sample = rows.next().unwrap().to_owned() + rows.nth(1).unwrap();
    run.put(CODEX, &sample);
    run.put("codex/archived_sessions/rollout-replay.jsonl", &sample);
    let session = run.open(Start::Initialize);
    let mut service = Service::new(&run.0);
    let cancel = AtomicBool::new(false);
    let read = call(&mut service, &session, READ, grant("codex"));
    assert_eq!(read["groups"], 2);
    let group = |index| json!({"grant":read["id"],"index":index});
    let denied = |service: &mut Service, index| {
        assert_eq!(
            service.handle(&session, PREVIEW, group(index), &cancel),
            Err(Error::Denied)
        );
    };
    denied(&mut service, 2);
    let first = call(&mut service, &session, PREVIEW, group(1));
    assert_eq!(first["added"], 1);
    denied(&mut service, 2);
    assert_eq!(
        call(&mut service, &session, COMMIT, commit(&first))["kind"],
        "committed"
    );
    denied(&mut service, 1);
    assert!(
        service
            .handle(&session, FOLLOW, grant("codex"), &cancel)
            .is_err()
    );
    let second = call(&mut service, &session, PREVIEW, group(2));
    assert_eq!(second["added"], 0);
    assert_eq!(
        call(
            &mut service,
            &session,
            "beta_cancel_import",
            lookup(&second)
        )["kind"],
        "cancelled"
    );
    let retry = call(&mut service, &session, PREVIEW, group(2));
    assert_ne!(retry["token"], second["token"]);
    assert_eq!(
        call(&mut service, &session, COMMIT, commit(&retry))["kind"],
        "committed"
    );
    denied(&mut service, 2);
    assert_eq!(
        call(&mut service, &session, RECEIPT, lookup(&first))["kind"],
        "committed"
    );
    call(&mut service, &session, FOLLOW, grant("codex"));
    let state = service.poll(&session, &cancel).unwrap();
    assert_eq!(state[0].files, 2);
    assert_eq!(state[0].lines, "0");
    assert!(state[0].last_success_ms.is_some());
}

#[test]
fn replacing_an_imported_file_revokes_follow_even_if_the_original_returns() {
    use agent_usage_monitor::monitor::{Phase, Problem};
    let run = Run::new();
    run.ide();
    let session = run.open(Start::Initialize);
    let mut service = Service::new(&run.0);
    let cancel = AtomicBool::new(false);
    let first = plan(&mut service, &session, "antigravity_ide");
    call(&mut service, &session, COMMIT, commit(&first));
    call(&mut service, &session, FOLLOW, grant("antigravity_ide"));
    let previous = service.poll(&session, &cancel).unwrap()[0].last_success_ms;
    assert!(previous.is_some());
    fs::rename(run.0.join(IDE), run.0.join("kept")).unwrap();
    run.ide();
    let states = service.poll(&session, &cancel).unwrap();
    assert_eq!(states[0].phase, Phase::Failed);
    assert_eq!(states[0].problem, Some(Problem::Changed));
    assert_eq!(states[0].last_success_ms, previous);
    assert!(!service.following());
    fs::rename(run.0.join("kept"), run.0.join(IDE)).unwrap();
    run.append();
    assert!(service.poll(&session, &cancel).unwrap().is_empty());
    assert_eq!(plan(&mut service, &session, "antigravity_ide")["added"], 1);
}
