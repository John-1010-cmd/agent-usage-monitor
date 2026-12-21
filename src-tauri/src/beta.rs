//! One explicit native owner. No environment defaults, ambient discovery,
//! client writes, WebView commands, or persisted source grants.
#[cfg(all(debug_assertions, target_os = "macos"))]
pub mod history;
pub mod login;
pub mod maintenance;

/// Opaque, process-local capabilities. Never derive a grant from a path,
/// database identifier, clock, or caller-provided operation ID.
pub(crate) fn token() -> String {
    use std::io::Read;
    let mut bytes = [0_u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .expect("system randomness unavailable");
    format!("{:032x}", u128::from_be_bytes(bytes))
}
use crate::{
    catalog::Catalog,
    dashboard::ReadError,
    json_object::Object,
    ledger::{
        backfill,
        maintenance::{self as snapshots, Report},
    },
    local_prices::{self, store as files},
    local_store::{self, Store},
    monitor::{History, HistoryRequest, Prices},
    sync::{Failure, Source},
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Initialize,
    Existing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Denied,
    Store(snapshots::Error),
    Pricing(local_prices::Error),
    Backfill(Failure),
    InvalidSettings,
    SystemSetting,
    Changed,
    /// The override file may already be durable. Block dependent writes and
    /// re-read before retrying. Never claim a rollback after a publication.
    RefreshRequired,
}
type Result<T> = std::result::Result<T, Error>;
impl From<snapshots::Error> for Error {
    fn from(e: snapshots::Error) -> Self {
        Self::Store(e)
    }
}
impl From<local_prices::Error> for Error {
    fn from(e: local_prices::Error) -> Self {
        Self::Pricing(e)
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum LoginIntent {
    #[default]
    Unchanged,
    Enable,
    Disable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoginState {
    Unavailable,
    Disabled,
    RequiresApproval,
    Enabled,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoginAction {
    None,
    Unavailable,
    AwaitUser,
    RequestEnable,
    RequestDisable,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    pub login: LoginIntent,
    pub history_refresh_seconds: u8,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            login: LoginIntent::Unchanged,
            history_refresh_seconds: 30,
        }
    }
}
impl Settings {
    fn checked(self) -> Result<Self> {
        if matches!(self.history_refresh_seconds, 0 | 5 | 10 | 30 | 60) {
            Ok(self)
        } else {
            Err(Error::InvalidSettings)
        }
    }

    /// A plan for the native owner. An app preference is never permission to
    /// register at login. This path makes no Service Management calls.
    pub fn login_action(self, status: LoginState) -> LoginAction {
        match (self.login, status) {
            (LoginIntent::Unchanged, _)
            | (LoginIntent::Enable, LoginState::Enabled)
            | (LoginIntent::Disable, LoginState::Disabled) => LoginAction::None,
            (_, LoginState::Unavailable) => LoginAction::Unavailable,
            (LoginIntent::Enable, LoginState::RequiresApproval) => LoginAction::AwaitUser,
            (LoginIntent::Enable, LoginState::Disabled) => LoginAction::RequestEnable,
            (LoginIntent::Disable, _) => LoginAction::RequestDisable,
        }
    }
}

pub struct Session {
    root: PathBuf,
    store: Store,
    base: Catalog,
    prices: Prices,
}

/// Holds the old owner's exclusive lock while the native caller compares
/// reports. Dropping it cancels the operation and retires that owner.
pub struct Transition {
    root: PathBuf,
    base: Catalog,
    plan: local_store::Activation,
}

impl Transition {
    pub fn current(&self) -> &Report {
        self.plan.current()
    }
    pub fn candidate(&self) -> &Report {
        self.plan.candidate()
    }
    pub fn confirm(self) -> Result<Session> {
        let store = self.plan.confirm()?;
        Session::attach(self.root, store, self.base)
    }
}

/// No Clone or Serialize. This single-use proposal remains on the native side.
pub struct PriceEdit {
    owner: u64,
    original: Option<Vec<u8>>,
    desired: Vec<u8>,
    prior_catalog: Option<Catalog>,
    next: Catalog,
    created: Instant,
    wall: SystemTime,
}
impl PriceEdit {
    pub fn entries(&self) -> usize {
        self.next.entries.len()
    }
    pub fn version(&self) -> &str {
        &self.next.version
    }
    pub fn changed(&self) -> bool {
        self.original.as_deref() != Some(self.desired.as_slice())
    }
}

impl Session {
    pub fn open(root: &Path, start: Start, base: &Catalog) -> Result<Self> {
        let base = base.validated().map_err(|_| local_prices::Error::Invalid)?;
        let store = match start {
            Start::Initialize => local_store::initialize(root)?,
            Start::Existing => local_store::open_existing(root)?,
        };
        Self::attach(root.to_owned(), store, base)
    }
    fn attach(root: PathBuf, store: Store, base: Catalog) -> Result<Self> {
        let mut session = Self {
            root,
            store,
            base,
            prices: Prices::Unavailable,
        };
        session.refresh_prices()?;
        Ok(session)
    }

    pub fn store(&self) -> &Store {
        &self.store
    }
    pub fn ready_store(&self) -> Result<&Store> {
        if !matches!(self.prices, Prices::Local | Prices::Builtin) {
            return Err(Error::RefreshRequired);
        }
        self.store.ledger()?;
        Ok(&self.store)
    }
    pub fn prices(&self) -> Prices {
        self.prices
    }

    pub fn history(
        &self,
        request: &HistoryRequest,
        now_ms: i64,
    ) -> std::result::Result<History, ReadError> {
        let db = self
            .store
            .ledger()
            .map_err(|_| ReadError::LedgerUnavailable)?;
        db.history(request, now_ms, self.store.generation())
    }

    fn read_settings(&self) -> Result<(Settings, Option<Vec<u8>>)> {
        self.store.ledger()?;
        let bytes = files::preferences(&self.root)?;
        let current = match &bytes {
            Some(raw) => serde_json::from_slice::<Object<Settings>>(raw)
                .map_err(|_| Error::InvalidSettings)?
                .0
                .checked()?,
            None => Settings::default(),
        };
        Ok((current, bytes))
    }

    pub fn settings(&self) -> Result<Settings> {
        self.read_settings().map(|(s, _)| s)
    }
    pub fn save_settings(&mut self, expected: Settings, next: Settings) -> Result<()> {
        next.checked()?;
        let (current, prior) = self.read_settings()?;
        if current != expected {
            return Err(Error::Changed);
        }
        if current == next {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&next).map_err(|_| Error::InvalidSettings)?;
        files::save_preferences(&self.root, &bytes, prior.as_deref())?;
        if self.settings()? != next {
            return Err(Error::Changed);
        }
        Ok(())
    }

    pub fn refresh_prices(&mut self) -> Result<Prices> {
        let directory = self.store.data_directory()?;
        let db = self.store.ledger()?;
        self.prices = match local_prices::reload(db, &directory, &self.base) {
            Ok(local_prices::Load::Builtin) => Prices::Builtin,
            Ok(local_prices::Load::Override) => Prices::Local,
            Err(_)
                if db
                    .active_catalog()
                    .map_err(|_| snapshots::Error::Storage)?
                    .is_some() =>
            {
                Prices::Retained
            }
            Err(_) => Prices::Unavailable,
        };
        Ok(self.prices)
    }

    pub fn prepare_prices(&self, bytes: &[u8]) -> Result<PriceEdit> {
        if bytes.len() as u64 > local_prices::LIMIT {
            return Err(local_prices::Error::TooLarge.into());
        }
        let next = local_prices::compose(&self.base, bytes)?;
        let directory = self.store.data_directory()?;
        let original = files::read(&directory)?;
        let db = self.store.ledger()?;
        if !db
            .compatible_price_version(&next)
            .map_err(|_| snapshots::Error::Storage)?
        {
            return Err(Error::Changed);
        }
        Ok(PriceEdit {
            owner: self.store.instance_id(),
            original,
            desired: bytes.into(),
            next,
            prior_catalog: db.active_catalog().map_err(|_| snapshots::Error::Storage)?,
            created: Instant::now(),
            wall: SystemTime::now(),
        })
    }

    /// Serialize with the collector on this owner. A valid published file is
    /// authoritative on restart even after a crash before SQLite activation.
    pub fn save_prices(&mut self, edit: PriceEdit) -> Result<()> {
        let dir = self.store.data_directory()?;
        let db = self.store.ledger()?;
        let ttl = Duration::from_secs(300);
        if self.store.instance_id() != edit.owner
            || edit.created.elapsed() >= ttl
            || edit.wall.elapsed().map_or(true, |d| d >= ttl)
            || files::read(&dir)? != edit.original
            || db.active_catalog().map_err(|_| snapshots::Error::Storage)? != edit.prior_catalog
        {
            return Err(Error::Changed);
        }
        if edit.changed()
            && files::save_prices(&dir, &edit.desired, edit.original.as_deref()).is_err()
        {
            self.prices = Prices::Unavailable;
            return Err(Error::RefreshRequired);
        }
        self.prices = Prices::Unavailable;
        let confirmed = (|| -> Result<()> {
            if files::read(&self.store.data_directory()?)?.as_deref() != Some(&edit.desired) {
                return Err(Error::Changed);
            }
            self.store
                .ledger()?
                .activate_catalog(&edit.next)
                .map_err(|_| Error::RefreshRequired)
        })();
        confirmed.map_err(|_| Error::RefreshRequired)?;
        self.prices = Prices::Local;
        Ok(())
    }

    pub fn backfill(&mut self, source: Source, size: usize) -> Result<backfill::Pass<'_>> {
        let observed = files::read(&self.store.data_directory()?)?;
        let expected = match &observed {
            Some(bytes) => local_prices::compose(&self.base, bytes)?,
            None => self.base.clone(),
        };
        let db = self.store.ledger()?;
        if !matches!(self.prices, Prices::Local | Prices::Builtin)
            || db
                .active_catalog()
                .map_err(|_| snapshots::Error::Storage)?
                .as_ref()
                != Some(&expected)
        {
            return Err(Error::Changed);
        }
        let owner = &self.store;
        let pass = backfill::start(db, source, size).map_err(Error::Backfill)?;
        Ok(pass.bind(move || {
            let dir = owner.data_directory().map_err(|_| Failure::Conflict)?;
            if files::read(&dir).map_err(|_| Failure::Conflict)? != observed {
                return Err(Failure::Conflict);
            }
            Ok(())
        }))
    }

    pub fn backup(&mut self, destination: &Path) -> Result<Report> {
        self.store
            .backup(destination, &self.base)
            .map_err(Into::into)
    }

    /// Produces a separate candidate. No active file has been replaced.
    pub fn restore(&mut self, backup: &Path, candidate: &Path) -> Result<Report> {
        self.store.ledger()?;
        snapshots::inspect(backup, &self.base)?
            .restore_into(candidate)
            .map_err(Into::into)
    }

    pub fn prepare_activation(self, candidate: &Path) -> Result<Transition> {
        let plan = self.store.prepare_activation(candidate, &self.base)?;
        Ok(Transition {
            plan,
            root: self.root,
            base: self.base,
        })
    }
    pub fn prepare_rollback(self) -> Result<Transition> {
        let plan = self.store.prepare_rollback(&self.base)?;
        Ok(Transition {
            plan,
            root: self.root,
            base: self.base,
        })
    }
}
