#![cfg(any(target_os = "macos", target_os = "linux"))]

use agent_usage_monitor::{
    beta::{Error, LoginIntent, Session, Start, maintenance::Service},
    catalog::Catalog,
    ledger::{Batch, Candidate, Ledger},
    pricing::Tokens,
};
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

const PRICES: &str = r#"{"entries":[{"source":"kimi","model":"demo","rates":["0","0","0","10"]}]}"#;

struct Fixture {
    work: PathBuf,
    root: PathBuf,
    session: Option<Session>,
    service: Service,
    cancel: AtomicBool,
}

fn base() -> Catalog {
    Catalog {
        version: "maintenance".into(),
        ..Default::default()
    }
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let work = loop {
            let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "beta-maintenance-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&work) {
                Ok(()) => break work,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        };
        let root = work.join("data/beta");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)
            .unwrap();
        let session = Some(Session::open(&root, Start::Initialize, &base()).unwrap());
        let service = Service::new(&root, &base());
        Self {
            work,
            root,
            session,
            service,
            cancel: AtomicBool::new(false),
        }
    }

    fn reopen(&mut self) {
        self.session = None;
        self.session = Some(Session::open(&self.root, Start::Existing, &base()).unwrap());
    }

    fn db(&self) -> &Ledger {
        self.session.as_ref().unwrap().store().ledger().unwrap()
    }
    fn generation(&self) -> String {
        self.session.as_ref().unwrap().store().generation().into()
    }
    fn request(&mut self, command: &str, request: Value) -> Result<Value, Error> {
        self.service
            .handle(&mut self.session, command, request, &self.cancel)
    }
    fn prepare(&mut self, request: Value) -> String {
        let out = self
            .request("beta_prepare_maintenance", request.clone())
            .unwrap();
        assert_eq!(out["kind"], request["kind"]);
        assert!(out["expiresAt"].as_u64().is_some());
        assert!(!out.to_string().contains("beta-maintenance-"));
        assert!(!out.to_string().contains("demo"));
        assert!(self.service.pending());
        let token = out["token"].as_str().unwrap();
        assert_eq!(token.len(), 32);
        token.into()
    }
    fn confirm(&mut self, cmd: &str, token: &str) -> String {
        let result = self
            .request(cmd, json!({"token":token,"authorize":true}))
            .unwrap();
        result["status"].as_str().unwrap().into()
    }
    fn run(&mut self, cmd: &str, request: Value) {
        let token = self.prepare(request);
        assert_eq!(self.confirm(cmd, &token), "completed");
        assert_eq!(self.confirm(cmd, &token), "expired");
    }
    fn ingest(&self, count: usize) {
        let events = (0..count)
            .map(|i| Candidate {
                key: format!("e-{i}"),
                revision: 1,
                raw_model: Some("demo".into()),
                tokens: Tokens {
                    new_input: Some(0),
                    cache_read: Some(0),
                    cache_write: Some(0),
                    output: Some(7),
                    ..Default::default()
                },
                ..Default::default()
            })
            .collect::<Vec<_>>();
        self.db()
            .commit(Batch {
                source: "kimi",
                stream: "s",
                from: 0,
                through: 1,
                events: &events,
                states: &[],
            })
            .unwrap();
    }
    fn rollout(&self) -> PathBuf {
        let path = self
            .work
            .join("codex/sessions/2025/01/01/rollout-demo.jsonl");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path.parent().unwrap())
            .unwrap();
        let fixture = include_str!("fixtures/ac1-01/rollout.jsonl");
        let mut lines = fixture.split_inclusive('\n');
        let body = lines.next().unwrap().to_owned() + lines.nth(1).unwrap();
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        path
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.session = None;
        fs::remove_dir_all(&self.work).unwrap();
    }
}

#[test]
fn capabilities_are_owner_bound_single_use_and_never_register_login() {
    fn assert_send<T: Send>() {}
    assert_send::<Service>();
    let mut f = Fixture::new();
    for request in [
        json!({"kind":"backup","path":"/ignored"}),
        json!({"kind":"login","enabled":true,"execute":true}),
        json!({"kind":"rebuild","source":"kimi"}),
        json!({"kind":"backfill","source":"unknown"}),
        json!({"kind":"backfill","source":"claude"}),
        json!({"kind":"savePrices","document":PRICES.replace("kimi","claude")}),
        json!({"kind":"savePrices","document":PRICES.replace("demo","../demo")}),
        json!({"kind":"savePrices","document":PRICES.replace("demo",&"a".repeat(97))}),
        json!({"kind":"savePrices","document":r#"{"entries":[],"multipliers":{"claude":"2"}}"#}),
        json!({"kind":"delete"}),
    ] {
        assert!(f.request("beta_prepare_maintenance", request).is_err());
    }
    let cmd = "beta_login_preference";
    let login = json!({"kind":"login","enabled":true});
    let old = f.prepare(login.clone());
    assert!(!f.root.join("preferences.json").exists());
    assert!(
        f.request(cmd, json!({"token":old,"authorize":false}))
            .is_err()
    );
    assert!(
        f.request("beta_backup", json!({"token":old,"authorize":true}))
            .is_err()
    );
    assert_eq!(
        f.request("beta_cancel_maintenance", json!({"token":old}))
            .unwrap(),
        Value::Null
    );
    assert!(!f.service.pending());
    assert_eq!(f.confirm(cmd, &old), "expired");
    let restart = f.prepare(login.clone());
    f.reopen();
    assert_eq!(f.confirm(cmd, &restart), "expired");
    let stale = f.prepare(login.clone());
    f.ingest(1);
    assert_eq!(f.confirm(cmd, &stale), "expired");
    f.run(cmd, login);
    assert_eq!(
        f.session.as_ref().unwrap().settings().unwrap().login,
        LoginIntent::Enable
    );
}

#[test]
fn confirmed_backfill_pages_continue_after_cancellation_without_repricing_prior_pages() {
    let mut f = Fixture::new();
    f.ingest(257);
    let token = f.prepare(json!({"kind":"savePrices","document":PRICES}));
    assert!(!f.root.join("local-data/model-pricing.json").exists());
    assert_eq!(f.confirm("beta_save_prices", &token), "completed");
    let charged = |f: &Fixture, i: usize| {
        f.db()
            .get("kimi", &format!("e-{i}"))
            .unwrap()
            .unwrap()
            .charge
            .is_some()
    };
    let request = json!({"kind":"backfill","source":"kimi"});
    let first = f.prepare(request.clone());
    assert!(!charged(&f, 0));
    assert_eq!(f.confirm("beta_backfill", &first), "completed");
    assert!(charged(&f, 255));
    assert!(!charged(&f, 256));
    let cancel = f.prepare(request.clone());
    f.cancel.store(true, Ordering::Release);
    assert_eq!(f.confirm("beta_backfill", &cancel), "cancelled");
    f.cancel.store(false, Ordering::Release);
    assert!(!charged(&f, 256));
    f.run("beta_backfill", request);
    assert!(charged(&f, 256));
    assert_eq!(f.db().cursor("kimi", "s").unwrap(), 1);
}

#[test]
fn explicit_backup_survives_restart_and_restore_and_rollback_change_generation() {
    let mut f = Fixture::new();
    let backup = f.prepare(json!({"kind":"backup"}));
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 1);
    assert_eq!(f.confirm("beta_backup", &backup), "completed");
    f.ingest(1);
    f.reopen();
    f.service = Service::new(&f.root, &base());
    let old = f.generation();
    let restore = f.prepare(json!({"kind":"restore"}));
    assert!(f.db().get("kimi", "e-0").unwrap().is_some());
    assert_eq!(f.confirm("beta_restore", &restore), "completed");
    assert_ne!(f.generation(), old);
    assert!(f.db().get("kimi", "e-0").unwrap().is_none());
    let switched = f.generation();
    f.run("beta_rollback", json!({"kind":"rollback"}));
    assert_ne!(f.generation(), switched);
    assert!(f.db().get("kimi", "e-0").unwrap().is_some());
    let pointer = f.root.join("latest-beta-backup");
    fs::remove_file(&pointer).unwrap();
    symlink(f.root.join("active-store.json"), &pointer).unwrap();
    assert!(
        f.request("beta_prepare_maintenance", json!({"kind":"restore"}))
            .is_err()
    );
}

#[test]
fn rebuild_requires_exact_demo_generation_and_leaves_no_preview_artifacts() {
    use agent_usage_monitor::{
        codex,
        discovery::{self, Evidence, Roots},
    };
    use std::ops::ControlFlow;
    let mut f = Fixture::new();
    f.ingest(1);
    let path = f.rollout();
    let rebuild = json!({"kind":"rebuild","source":"codex"});
    assert!(
        f.request("beta_prepare_maintenance", rebuild.clone())
            .is_err()
    );
    let selection = discovery::discover(Roots {
        kimi: None,
        codex: Some(&f.work.join("codex")),
    });
    selection.import_groups(1).unwrap()[0]
        .plan(
            f.db(),
            |_| {
                Some(Evidence::Codex(Box::new(|_| {
                    Some(codex::Binding::Response)
                })))
            },
            |_, _| ControlFlow::Continue(()),
        )
        .unwrap()
        .confirm()
        .unwrap();
    let old = f.prepare(rebuild.clone());
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 1);
    assert!(
        f.db()
            .get("codex", "synthetic-response-c")
            .unwrap()
            .is_some()
    );
    fs::rename(&path, f.work.join("prior")).unwrap();
    f.rollout();
    assert_ne!(f.confirm("beta_rebuild", &old), "completed");
    assert!(
        f.request("beta_prepare_maintenance", rebuild.clone())
            .is_err()
    );
    fs::remove_file(&path).unwrap();
    fs::rename(f.work.join("prior"), &path).unwrap();
    let start = f.generation();
    f.run("beta_rebuild", rebuild.clone());
    assert_ne!(start, f.generation());
    assert!(
        f.db()
            .get("codex", "synthetic-response-c")
            .unwrap()
            .is_some()
    );
    assert!(f.db().get("kimi", "e-0").unwrap().is_some());
    fs::write(path, b"wrong input\n").unwrap();
    assert!(f.request("beta_prepare_maintenance", rebuild).is_err());
}
