#![cfg(any(target_os = "linux", target_os = "macos"))]

use agent_usage_monitor::{
    antigravity,
    beta_ingest::{Consent, Error, Phase, Workflow},
    client_capabilities::{Client, Denied, Origin, Route},
    codex,
    discovery::{AntigravityRoots, Area, Candidate, Evidence, Roots},
    kimi,
    local_store::{self, Store},
    monitor::{Phase as ScanPhase, Tool},
    sync::{Failure, Source},
};
use std::{
    fs::{self, DirBuilder},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};

struct Run(PathBuf);

impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "beta-ingest-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create isolated beta fixture: {e}"),
            }
        }
    }
    fn put(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn mixed(&self, store: &Store) -> Workflow {
        Workflow::synthetic(
            store,
            Roots {
                kimi: Some(&self.0.join("k")),
                codex: Some(&self.0.join("c")),
            },
            AntigravityRoots {
                app: Some(&self.0.join("app")),
                ide: Some(&self.0.join("ide")),
            },
            1,
        )
        .unwrap()
    }
    fn prepare(&self) {
        self.put(
            WIRE,
            include_str!("fixtures/ac1-01/wire.jsonl")
                .split_inclusive('\n')
                .nth(1)
                .unwrap(),
        );
        self.put(ROLLOUT, &codex_file());
        let row = include_str!("fixtures/antigravity/app.jsonl")
            .split_inclusive('\n')
            .next()
            .unwrap();
        self.put(&format!("app/{TRANSCRIPT}"), row);
        self.put(
            &format!("ide/{TRANSCRIPT}"),
            &row.replace("antigravity_app", "antigravity_ide"),
        );
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

const WIRE: &str = "k/sessions/wm_private/session_demo/agents/main/wire.jsonl";
const ROLLOUT: &str = "c/sessions/2000/01/02/rollout-live.jsonl";
const TRANSCRIPT: &str = "brain/demo-session/.system_generated/logs/transcript.jsonl";

fn codex_file() -> String {
    let mut rows = include_str!("fixtures/ac1-01/rollout.jsonl").split_inclusive('\n');
    rows.next().unwrap().to_owned() + rows.nth(1).unwrap()
}
fn evidence(file: &Candidate) -> Option<Evidence<'static>> {
    Some(match file.area() {
        Area::Kimi => Evidence::Kimi(Box::new(|_, _| {
            Some(kimi::Binding::Independent(kimi::Identity {
                key: "step-one".into(),
                session: "synthetic".into(),
                agent: None,
                parent_agent: None,
            }))
        })),
        Area::Sessions | Area::Archive => {
            Evidence::Codex(Box::new(|_| Some(codex::Binding::Response)))
        }
        Area::AntigravityApp | Area::AntigravityIde => Evidence::Antigravity(Box::new(|_| {
            Some(antigravity::Binding {
                conversation_id: "demo-session".into(),
                response_id: "demo-first".into(),
            })
        })),
    })
}

#[test]
fn real_clients_denied_before_any_path_check_and_fixtures_stay_local() {
    let run = Run::new();
    let store = local_store::initialize(&run.0).unwrap();
    let client = Client {
        source: Source::Kimi,
        origin: Origin::ConfirmedClient,
        name: "Kimi Code Desktop",
        version: "1.7.1",
        platform: "macOS",
        route: Route::KimiCliProxyApi,
    };
    let invalid = Path::new("../not-selected");
    assert!(matches!(
        Workflow::client(&store, client, invalid, Consent::Denied, 1),
        Err(Error::Unauthorized)
    ));
    assert!(matches!(
        Workflow::client(&store, client, invalid, Consent::Granted(Source::Codex), 1),
        Err(Error::Unauthorized)
    ));
    assert!(matches!(
        Workflow::client(&store, client, invalid, Consent::Granted(Source::Kimi), 1),
        Err(Error::Denied(Denied::Unverified))
    ));
    for source in [Source::AntigravityApp, Source::AntigravityIde] {
        assert!(matches!(
            Workflow::client(
                &store,
                Client {
                    source,
                    route: Route::AntigravityOriginal,
                    ..client
                },
                invalid,
                Consent::Granted(source),
                1
            ),
            Err(Error::Denied(Denied::NoExactMatch))
        ));
    }
    let link = run.0.join("alias");
    symlink(&run.0, &link).unwrap();
    for bad in [invalid, &link, &run.0.join("../outside")] {
        assert!(
            Workflow::synthetic(
                &store,
                Roots {
                    kimi: Some(bad),
                    codex: None
                },
                Default::default(),
                1
            )
            .is_err()
        );
    }
    assert!(
        Workflow::synthetic(
            &store,
            Roots {
                kimi: Some(&run.0),
                codex: Some(&run.0)
            },
            Default::default(),
            1
        )
        .is_err()
    );
}

#[test]
fn explicit_review_precedes_follow_and_each_poll_rediscovers() {
    let run = Run::new();
    run.prepare();
    let store = local_store::initialize(&run.0).unwrap();
    let mut flow = run.mixed(&store);
    let cancel = AtomicBool::new(false);
    assert_eq!(flow.status().phase, Phase::Reviewing);
    assert_eq!((flow.status().groups, flow.status().files), (4, 4));
    assert_eq!(flow.start_following(), Err(Error::WrongPhase));
    for (index, source) in [
        Source::Kimi,
        Source::Codex,
        Source::AntigravityApp,
        Source::AntigravityIde,
    ]
    .into_iter()
    .enumerate()
    {
        let mut seen = false;
        let review = flow
            .preview(&store, &cancel, evidence, |i, _| {
                assert_eq!(i, index);
                seen = true;
            })
            .unwrap()
            .unwrap();
        assert!(seen);
        assert_eq!(review.reports().count(), 1);
        assert_eq!(review.totals(source).unwrap().added.records, 1);
        review.confirm(&cancel).unwrap();
        assert_eq!(flow.status().confirmed, index + 1);
        assert_eq!(
            store
                .ledger()
                .unwrap()
                .last_sync_success_ms(source)
                .unwrap(),
            None
        );
    }
    assert!(
        flow.preview(&store, &cancel, evidence, |_, _| {})
            .unwrap()
            .is_none()
    );
    assert_eq!(flow.status().phase, Phase::Ready);
    flow.start_following().unwrap();
    flow.pause().unwrap();
    run.put(
        "c/archived_sessions/rollout-other.jsonl",
        &codex_file()
            .replace("response-c", "response-d")
            .replace("crash-thread", "other-thread"),
    );
    assert_eq!(flow.poll(&store, &cancel, evidence), Err(Error::WrongPhase));
    flow.resume().unwrap();
    let states = flow.poll(&store, &cancel, evidence).unwrap();
    assert_eq!(states.len(), 4);
    assert!(
        states
            .iter()
            .all(|s| s.phase == ScanPhase::Following && s.last_success_ms.is_some())
    );
    let codex = states.iter().find(|s| s.source == Tool::Codex).unwrap();
    assert_eq!((codex.files, codex.lines.as_str()), (2, "2"));
    assert!(
        flow.poll(&store, &cancel, evidence)
            .unwrap()
            .iter()
            .all(|s| s.lines == "0")
    );
    fs::rename(run.0.join("k"), run.0.join("old-k")).unwrap();
    fs::create_dir(run.0.join("k")).unwrap();
    assert!(
        flow.poll(&store, &cancel, |_| panic!(
            "replacement must fail before evidence"
        ))
        .is_err()
    );
}

#[test]
fn dropped_expired_cancelled_reviews_and_new_store_never_inherit_consent() {
    let run = Run::new();
    run.prepare();
    let store = local_store::initialize(&run.0).unwrap();
    let mut flow = run.mixed(&store);
    let cancel = AtomicBool::new(false);
    assert!(matches!(
        flow.preview(&store, &cancel, evidence, |_, _| cancel
            .store(true, Ordering::Release)),
        Err(Error::Import(Failure::Cancelled))
    ));
    cancel.store(false, Ordering::Release);
    assert_eq!(
        flow.preview(&store, &cancel, evidence, |_, _| {})
            .unwrap()
            .unwrap()
            .confirm_within(Duration::ZERO),
        Err(Error::Import(Failure::PreviewExpired))
    );
    let review = flow
        .preview(&store, &cancel, evidence, |_, _| {})
        .unwrap()
        .unwrap();
    cancel.store(true, Ordering::Release);
    assert_eq!(
        review.confirm(&cancel),
        Err(Error::Import(Failure::Cancelled))
    );
    assert_eq!(flow.status().confirmed, 0);
    cancel.store(false, Ordering::Release);
    assert!(flow.preview(&store, &cancel, |_| None, |_, _| {}).is_err());
    let review = flow
        .preview(&store, &cancel, evidence, |_, _| {})
        .unwrap()
        .unwrap();
    assert_eq!(review.totals(Source::Kimi).unwrap().added.records, 1);
    review.confirm(&cancel).unwrap();
    drop(store);
    let reopened = local_store::open_existing(&run.0).unwrap();
    assert!(matches!(
        flow.preview(&reopened, &cancel, evidence, |_, _| {}),
        Err(Error::StoreChanged)
    ));
    let mut fresh = run.mixed(&reopened);
    let initial = fresh
        .preview(&reopened, &cancel, evidence, |_, _| {})
        .unwrap()
        .unwrap();
    assert_eq!(
        initial.totals(Source::Kimi).map_or(0, |t| t.added.records),
        0
    );
    initial.confirm(&cancel).unwrap();
    assert_eq!(fresh.status().confirmed, 1);
}
