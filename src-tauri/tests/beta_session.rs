#![cfg(any(target_os = "macos", target_os = "linux"))]
use agent_usage_monitor::{
    beta::{Error, LoginAction, LoginIntent, LoginState, Session, Settings, Start},
    catalog::Catalog,
    ledger::{Batch, Candidate},
    monitor::Prices,
    pricing::Tokens,
    sync::Source,
};
use std::{
    fs::{self, DirBuilder},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, MetadataExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "beta-owner-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
    }
    fn open(&self, start: Start) -> Session {
        Session::open(&self.0, start, &base()).unwrap()
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}
fn base() -> Catalog {
    Catalog {
        version: "local-fixture".into(),
        ..Catalog::default()
    }
}
const PRICES: &[u8] =
    br#"{"entries":[{"source":"kimi","model":"demo","rates":["0","0","0","10"]}]}"#;
const FREE: &[u8] = br#"{"entries":[{"source":"kimi","model":"demo","rates":["0","0","0","0"]}]}"#;

#[test]
fn a_preference_never_implies_system_permission_and_pending_approval_is_not_enabled() {
    use agent_usage_monitor::beta::login::LoginService;
    use std::cell::Cell;
    struct Mock(Cell<LoginState>, Cell<usize>);
    impl LoginService for Mock {
        fn status(&self) -> LoginState {
            self.0.get()
        }
        fn set_enabled(&self, enabled: bool) -> Result<LoginState, Error> {
            self.1.set(self.1.get() + 1);
            self.0.set(if enabled {
                LoginState::RequiresApproval
            } else {
                LoginState::Disabled
            });
            Ok(self.status())
        }
    }
    let mock = Mock(Cell::new(LoginState::Disabled), Cell::new(0));
    let root = Root::new();
    let mut session = root.open(Start::Initialize);
    let current = session.settings().unwrap();
    let next = Settings {
        login: LoginIntent::Enable,
        ..current
    };
    session.save_settings(current, next).unwrap();
    let stale = session.prepare_login(&mock).unwrap();
    assert_eq!(stale.action(), LoginAction::RequestEnable);
    mock.0.set(LoginState::Enabled);
    assert_eq!(stale.confirm(&mut session), Err(Error::Changed));
    assert_eq!(mock.1.get(), 0);
    mock.0.set(LoginState::Disabled);
    let request = session.prepare_login(&mock).unwrap();
    assert_eq!(
        request.confirm(&mut session).unwrap(),
        LoginState::RequiresApproval
    );
    let pending = session.prepare_login(&mock).unwrap();
    assert_eq!(pending.action(), LoginAction::AwaitUser);
    assert_eq!(
        pending.confirm(&mut session).unwrap(),
        LoginState::RequiresApproval
    );
    assert_eq!(mock.1.get(), 1);
    session
        .save_settings(
            next,
            Settings {
                login: LoginIntent::Disable,
                ..next
            },
        )
        .unwrap();
    assert_eq!(
        session
            .prepare_login(&mock)
            .unwrap()
            .confirm(&mut session)
            .unwrap(),
        LoginState::Disabled
    );
    assert_eq!(mock.1.get(), 2);
}

#[test]
fn reopening_is_explicit_and_preferences_never_grant_login_or_file_access() {
    let root = Root::new();
    assert!(Session::open(&root.0, Start::Existing, &base()).is_err());
    assert!(!root.0.join("local-data").exists());
    let mut session = root.open(Start::Initialize);
    assert!(Session::open(&root.0, Start::Existing, &base()).is_err());
    let old = session.settings().unwrap();
    assert_eq!(old, Settings::default());
    assert_eq!(old.login_action(LoginState::Enabled), LoginAction::None);
    let desired = Settings {
        login: LoginIntent::Enable,
        history_refresh_seconds: 10,
    };
    session.save_settings(old, desired).unwrap();
    assert_eq!(session.save_settings(old, old), Err(Error::Changed));
    assert_eq!(
        session.save_settings(
            desired,
            Settings {
                history_refresh_seconds: 1,
                ..desired
            }
        ),
        Err(Error::InvalidSettings)
    );
    assert_eq!(
        desired.login_action(LoginState::Unavailable),
        LoginAction::Unavailable
    );
    assert_eq!(
        desired.login_action(LoginState::Disabled),
        LoginAction::RequestEnable
    );
    assert_eq!(
        desired.login_action(LoginState::RequiresApproval),
        LoginAction::AwaitUser
    );
    assert_eq!(desired.login_action(LoginState::Enabled), LoginAction::None);
    drop(session);
    let saved = root.0.join("preferences.json");
    assert_eq!(saved.metadata().unwrap().mode() & 0o777, 0o600);
    let session = root.open(Start::Existing);
    assert_eq!(session.settings().unwrap(), desired);
    let body = fs::read_to_string(&saved).unwrap();
    assert!(!body.contains("beta-owner") && !body.contains("source"));
    fs::write(
        &saved,
        br#"{"login":"enable","historyRefreshSeconds":10,"root":"/"}"#,
    )
    .unwrap();
    assert!(session.settings().is_err());
    fs::remove_file(&saved).unwrap();
    symlink(root.0.join("local-data/usage.sqlite3"), saved).unwrap();
    assert!(session.settings().is_err());
}

#[test]
fn price_confirmation_is_scoped_to_one_owner_and_changes_future_pricing_only() {
    let root = Root::new();
    let mut session = root.open(Start::Initialize);
    let candidate = Candidate {
        key: "demo".into(),
        raw_model: Some("demo".into()),
        revision: 1,
        tokens: Tokens {
            new_input: Some(0),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(7),
            ..Default::default()
        },
        ..Default::default()
    };
    session
        .store()
        .ledger()
        .unwrap()
        .commit(Batch {
            source: "kimi",
            stream: "test",
            from: 0,
            through: 1,
            events: &[candidate],
            states: &[],
        })
        .unwrap();
    let proposal = session.prepare_prices(PRICES).unwrap();
    let stale = session.prepare_prices(FREE).unwrap();
    assert!(!root.0.join("local-data/model-pricing.json").exists());
    assert_eq!(session.prices(), Prices::Builtin);
    session.save_prices(proposal).unwrap();
    assert_eq!(session.prices(), Prices::Local);
    assert_eq!(session.save_prices(stale), Err(Error::Changed));
    assert!(
        session
            .prepare_prices(br#"{"entries":[],"entries":[]}"#)
            .is_err()
    );
    let cancel = AtomicBool::new(false);
    let read = |session: &Session| {
        session
            .store()
            .ledger()
            .unwrap()
            .get("kimi", "demo")
            .unwrap()
            .unwrap()
            .charge
    };
    assert_eq!(read(&session), None);
    let mut pass = session.backfill(Source::Kimi, 15).unwrap();
    let page = pass.preview(&cancel).unwrap().unwrap();
    assert_eq!(page.summary().amount_usd.as_deref(), Some("0.00007"));
    let price_file = root.0.join("local-data/model-pricing.json");
    fs::write(&price_file, FREE).unwrap();
    assert!(page.confirm(&cancel).is_err());
    assert_eq!(pass.through(), 0);
    fs::write(&price_file, PRICES).unwrap();
    let page = pass.preview(&cancel).unwrap().unwrap();
    page.confirm(&cancel).unwrap();
    assert!(pass.preview(&cancel).unwrap().is_none());
    drop(pass);
    let restart = session.prepare_prices(FREE).unwrap();
    drop(session);
    let mut session = root.open(Start::Existing);
    assert_eq!(session.save_prices(restart), Err(Error::Changed));
    let free = session.prepare_prices(FREE).unwrap();
    session.save_prices(free).unwrap();
    assert_eq!(read(&session).unwrap().total, "0.00007");
    let backup = root.0.join("backup-session");
    let report = session.backup(&backup).unwrap();
    assert_eq!(report.sources["kimi"].estimated, 1);
    assert_eq!(
        session
            .restore(&backup, &root.0.join("candidate-session"))
            .unwrap(),
        report
    );
    let conflicted = session.prepare_prices(PRICES).unwrap();
    let path = root.0.join("local-data/model-pricing.json");
    fs::write(&path, b"bad").unwrap();
    assert_eq!(session.save_prices(conflicted), Err(Error::Changed));
    assert_eq!(fs::read(&path).unwrap(), b"bad");
    assert_eq!(session.refresh_prices().unwrap(), Prices::Retained);
    assert!(session.backup(&root.0.join("backup-corrupt")).is_err());
    assert!(session.backfill(Source::Kimi, 1).is_err());
    let repaired = session.prepare_prices(PRICES).unwrap();
    session.save_prices(repaired).unwrap();
    assert_eq!(session.prices(), Prices::Local);
    assert_eq!(read(&session).unwrap().total, "0.00007");
    let old_generation = session.store().generation().to_owned();
    let stale = session.prepare_prices(FREE).unwrap();
    let plan = session
        .prepare_activation(&root.0.join("candidate-session"))
        .unwrap();
    assert_eq!(plan.candidate(), &report);
    assert_ne!(
        plan.current().override_sha256,
        plan.candidate().override_sha256
    );
    let mut switched = plan.confirm().unwrap();
    assert_ne!(old_generation, switched.store().generation());
    assert_eq!(switched.save_prices(stale), Err(Error::Changed));
    assert_eq!(
        fs::read(
            switched
                .store()
                .data_directory()
                .unwrap()
                .join("model-pricing.json")
        )
        .unwrap(),
        FREE
    );
    let restored = switched.prepare_rollback().unwrap().confirm().unwrap();
    assert_eq!(
        fs::read(
            restored
                .store()
                .data_directory()
                .unwrap()
                .join("model-pricing.json")
        )
        .unwrap(),
        PRICES
    );
    assert_eq!(read(&restored).unwrap().total, "0.00007");
}
