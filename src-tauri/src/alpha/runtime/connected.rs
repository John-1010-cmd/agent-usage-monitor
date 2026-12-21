//! Interactive Beta is constructed only by the owner of a claimed debug home.
//! All database operations share one lock, including snapshots, activation and
//! periodic follow. Cancellation must be able to signal a busy writer.
use super::{AlphaHome, Runtime, UNAVAILABLE};
use crate::{
    beta::{self, Session, history, maintenance},
    catalog::Catalog,
    dashboard::{ReadError, Reply, Request, SyncStatus},
    monitor::{Collection, History, HistoryRequest, Phase, Problem, SourceProgress, Tool},
    sync::Source,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

const INVALID: ReadError = ReadError::InvalidRequest;
type Result<T> = std::result::Result<T, ReadError>;

pub(super) struct Bridge {
    owner: Mutex<Owner>,
    active: Mutex<BTreeMap<String, Arc<AtomicBool>>>,
}

/// Register before dispatch to the blocking pool. A queued task can be
/// cancelled even when all pool threads are waiting for an earlier writer.
struct Operation {
    owner: Arc<Bridge>,
    id: String,
    cancel: Arc<AtomicBool>,
}

impl Drop for Operation {
    fn drop(&mut self) {
        if let Ok(mut active) = self.owner.active.lock() {
            active.remove(&self.id);
        }
    }
}

struct Owner {
    root: PathBuf,
    session: Option<Session>,
    history: history::Service,
    maintenance: maintenance::Service,
    generation: String,
    version: u64,
    progress: Vec<SourceProgress>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum Control {
    Pause {},
    Resume {},
    Refresh {},
    Stop { source: Tool },
}

fn source(tool: Tool) -> Source {
    match tool {
        Tool::Kimi => Source::Kimi,
        Tool::Codex => Source::Codex,
        Tool::Claude => Source::Claude,
        Tool::AntigravityApp => Source::AntigravityApp,
        Tool::AntigravityIde => Source::AntigravityIde,
    }
}

fn operation(request: &mut Value) -> Result<String> {
    let id = request
        .as_object_mut()
        .and_then(|args| args.remove("operation"))
        .ok_or(INVALID)?;
    let Value::String(id) = id else {
        return Err(INVALID);
    };
    if id.len() != 32 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(INVALID);
    }
    Ok(id)
}

fn public_error(err: beta::Error) -> ReadError {
    match err {
        beta::Error::Denied => INVALID,
        beta::Error::Changed => ReadError::SnapshotExpired,
        _ => UNAVAILABLE,
    }
}

impl Owner {
    fn session(&self) -> Result<&Session> {
        self.session.as_ref().ok_or(UNAVAILABLE)
    }

    fn status(&self, paused: bool) -> Result<Value> {
        self.session()?.store().ledger().map_err(|_| UNAVAILABLE)?;
        Ok(json!({
            "generation": self.generation,
            // A saved preference is independent of the system login item.
            // An unreadable settings file must not disable stop or pause.
            "loginPreference": self.session()?.settings().ok().map(|s|s.login),
            "paused": paused,
            "clients": self.history.clients(),
            "following": self.history.following_sources().into_iter().map(Source::name).collect::<Vec<_>>(),
        }))
    }

    fn collection(&self, paused: bool) -> Result<Collection> {
        let active = self.history.following_sources();
        let sources = [
            Tool::Kimi,
            Tool::Codex,
            Tool::AntigravityApp,
            Tool::AntigravityIde,
        ]
        .into_iter()
        .map(|tool| {
            if active.contains(&source(tool)) {
                self.progress
                    .iter()
                    .find(|s| s.source == tool)
                    .cloned()
                    .unwrap_or_else(|| SourceProgress {
                        phase: Phase::Scanning,
                        ..SourceProgress::idle(tool)
                    })
            } else {
                SourceProgress::idle(tool)
            }
        })
        .collect();
        Ok(Collection {
            enabled: true,
            paused,
            version: self.version.to_string(),
            prices: Some(self.session()?.prices()),
            sources,
        })
    }

    fn stamp(&self) -> Result<(u64, u64)> {
        self.session()?
            .store()
            .ledger()
            .map_err(|_| UNAVAILABLE)?
            .history_stamp()
            .map_err(|_| UNAVAILABLE)
    }

    fn dispatch(
        &mut self,
        runtime: &Runtime,
        command: &str,
        mut request: Value,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        if runtime.shared.cancelled.load(Ordering::Acquire)
            || (command != "beta_confirm_import" && cancel.load(Ordering::Acquire))
        {
            return Err(UNAVAILABLE);
        }
        match command {
            "beta_status" if request == json!({}) => self.status(runtime.collection_paused()),
            "beta_control_collection" => {
                match serde_json::from_value(request).map_err(|_| INVALID)? {
                    Control::Pause {} => runtime.pause_collection(),
                    Control::Resume {} => runtime.resume_collection(),
                    Control::Refresh {} => runtime.refresh_collection(),
                    Control::Stop { source: tool } if tool != Tool::Claude => {
                        self.history.stop_following(source(tool));
                        self.progress.retain(|s| s.source != tool);
                    }
                    Control::Stop { .. } => return Err(INVALID),
                }
                self.status(runtime.collection_paused())
            }
            "beta_authorize_read"
            | "beta_authorize_follow"
            | "beta_preview_import"
            | "beta_confirm_import"
            | "beta_read_receipt"
            | "beta_cancel_import" => {
                // New grants must originate from this owner, even when an
                // old UI request was queued behind restore or rollback.
                if matches!(command, "beta_authorize_read" | "beta_authorize_follow") {
                    let generation = request
                        .as_object_mut()
                        .and_then(|args| args.remove("generation"))
                        .ok_or(INVALID)?;
                    if generation.as_str() != Some(self.generation.as_str()) {
                        return Err(ReadError::SnapshotExpired);
                    }
                }
                let session = self.session.as_ref().ok_or(UNAVAILABLE)?;
                let reply = self
                    .history
                    .handle(session, command, request, cancel)
                    .map_err(public_error)?;
                if command == "beta_confirm_import" && reply["kind"] == "committed" {
                    self.version += 1;
                }
                if matches!(
                    command,
                    "beta_authorize_follow" | "beta_cancel_import" | "beta_confirm_import"
                ) {
                    runtime.refresh_collection();
                }
                Ok(reply)
            }
            "beta_prepare_maintenance"
            | "beta_cancel_maintenance"
            | "beta_save_prices"
            | "beta_backfill"
            | "beta_backup"
            | "beta_restore"
            | "beta_rebuild"
            | "beta_rollback"
            | "beta_login_preference" => {
                let before = self.session()?.store().instance_id();
                let reply = self
                    .maintenance
                    .handle(&mut self.session, command, request, cancel);
                // Even a failed switch can retire the original owner. Never
                // carry grants, pending confirmations or progress across it.
                if self
                    .session
                    .as_ref()
                    .is_none_or(|s| s.store().instance_id() != before)
                {
                    self.history = history::Service::new(&self.root);
                    self.generation = beta::token();
                    self.progress.clear();
                    self.version += 1;
                } else if matches!(command, "beta_save_prices" | "beta_backfill")
                    && reply.as_ref().is_ok_and(|r| r["status"] == "completed")
                {
                    self.version += 1;
                }
                reply.map_err(public_error)
            }
            _ => Err(INVALID),
        }
    }
}

impl Bridge {
    pub(super) fn new(home: &AlphaHome, session: Session, base: &Catalog) -> Self {
        Self {
            active: Mutex::default(),
            owner: Mutex::new(Owner {
                root: home.root.clone(),
                session: Some(session),
                history: history::Service::new(&home.root),
                maintenance: maintenance::Service::new(&home.root.join("data/beta"), base),
                generation: beta::token(),
                version: 0,
                progress: vec![],
            }),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, Owner>> {
        self.owner.lock().map_err(|_| UNAVAILABLE)
    }

    pub(super) fn path(&self) -> Result<PathBuf> {
        self.lock()?
            .session()?
            .store()
            .data_directory()
            .map(|dir| dir.join("usage.sqlite3"))
            .map_err(|_| UNAVAILABLE)
    }

    pub(super) fn history(&self, request: &HistoryRequest, now: i64) -> Result<History> {
        self.lock()?.session()?.history(request, now)
    }

    pub(super) fn collection(&self, paused: bool) -> Result<Collection> {
        self.lock()?.collection(paused)
    }

    pub(super) fn poll(&self, cancel: &AtomicBool, suspended: impl FnOnce() -> bool) -> Result<()> {
        let mut owner = self.lock()?;
        if !owner.history.following()
            || owner.history.pending()
            || owner.maintenance.pending()
            || cancel.load(Ordering::Acquire)
            || suspended()
        {
            return Ok(());
        }
        let before = owner.stamp();
        let Owner {
            session, history, ..
        } = &mut *owner;
        let session = session.as_mut().ok_or(UNAVAILABLE)?;
        let result = session
            .refresh_prices()
            .and_then(|_| history.poll(session, cancel));
        if before.is_ok() && before != owner.stamp() {
            owner.version += 1;
        }
        match result {
            Ok(states) if !states.is_empty() => owner.progress = states,
            Ok(_) => (),
            Err(_) => {
                owner.progress = owner
                    .collection(false)?
                    .sources
                    .into_iter()
                    .map(|s| SourceProgress {
                        phase: Phase::Failed,
                        problem: Some(Problem::Storage),
                        ..s
                    })
                    .collect();
            }
        }
        Ok(())
    }

    pub(super) fn interrupt(&self) {
        if let Ok(active) = self.active.lock() {
            for cancel in active.values() {
                cancel.store(true, Ordering::Release);
            }
        }
    }

    pub(super) fn drain(&self) {
        // Wait for the last transaction before releasing the desktop guard.
        if let Ok(mut owner) = self.lock() {
            owner.session.take();
        }
    }
}

impl Runtime {
    pub fn interactive(&self) -> bool {
        self.shared.connected.is_some()
    }

    fn bridge(&self) -> Result<&Bridge> {
        self.shared.connected.as_deref().ok_or(UNAVAILABLE)
    }

    pub fn beta_sync_status(&self) -> Result<SyncStatus> {
        let owner = self.bridge()?.lock()?;
        let db = owner.session()?.store().ledger().map_err(|_| UNAVAILABLE)?;
        Ok(SyncStatus::Ready {
            last_success_ms: db.read_sync_times().map_err(|_| UNAVAILABLE)?,
        })
    }

    pub fn beta_dashboard(&self, request: &Request) -> Result<Reply> {
        if request.mode != crate::dashboard::Mode::Local
            || request.page == 0
            || (request.page > 1 && request.snapshot.is_none())
        {
            return Err(INVALID);
        }
        let owner = self.bridge()?.lock()?;
        let db = owner.session()?.store().ledger().map_err(|_| UNAVAILABLE)?;
        Ok(Reply::Ready {
            mode: request.mode,
            data: db.read_dashboard(request)?,
        })
    }

    pub fn queue_beta(
        &self,
        command: &str,
        mut request: Value,
    ) -> Result<impl FnOnce(&Self) -> Result<Value> + Send + use<>> {
        let bridge = self.shared.connected.as_ref().ok_or(UNAVAILABLE)?;
        if !request.is_object() || self.shared.cancelled.load(Ordering::Acquire) {
            return Err(INVALID);
        }
        let task = if matches!(
            command,
            "beta_authorize_read"
                | "beta_authorize_follow"
                | "beta_preview_import"
                | "beta_confirm_import"
        ) {
            let id = operation(&mut request)?;
            let cancel = Arc::new(AtomicBool::new(false));
            let mut active = bridge.active.lock().map_err(|_| UNAVAILABLE)?;
            if active.len() >= 8 || active.contains_key(&id) {
                return Err(INVALID);
            }
            active.insert(id.clone(), Arc::clone(&cancel));
            Some(Operation {
                owner: Arc::clone(bridge),
                id,
                cancel,
            })
        } else {
            None
        };
        let command = command.to_owned();
        let owner = Arc::clone(bridge);
        Ok(move |runtime: &Self| {
            if !Arc::ptr_eq(
                &owner,
                runtime.shared.connected.as_ref().ok_or(UNAVAILABLE)?,
            ) {
                return Err(UNAVAILABLE);
            }
            let cancel = task
                .as_ref()
                .map_or(&runtime.shared.cancelled, |op| op.cancel.as_ref());
            owner.lock()?.dispatch(runtime, &command, request, cancel)
        })
    }

    pub fn beta_command(&self, command: &str, mut request: Value) -> Result<Value> {
        if command == "beta_cancel_operation" {
            let bridge = self.bridge()?;
            let id = operation(&mut request)?;
            if request != json!({}) {
                return Err(INVALID);
            }
            let active = bridge.active.lock().map_err(|_| UNAVAILABLE)?;
            if let Some(cancel) = active.get(&id) {
                cancel.store(true, Ordering::Release);
                return Ok(Value::Bool(true));
            }
            return Ok(Value::Bool(false));
        }
        self.queue_beta(command, request)?(self)
    }
}
