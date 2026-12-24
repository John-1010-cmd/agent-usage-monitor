use agent_usage_monitor::{
    dashboard::{Mode, ReadError, Request, SyncStatus},
    dashboard_data::DashboardData,
    monitor::{Collection, History, HistoryRequest, Query},
};
use serde::Deserialize;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use tauri::{
    AppHandle, Builder, Manager, State, Wry,
    ipc::{InvokeBody, Request as IpcRequest},
};

const LEDGER_FILENAME: &str = "usage.sqlite3";
pub(crate) const CANDIDATE_IDENTIFIER: &str = "io.github.john1010cmd.agentusagemonitor.candidate";
type HistoryReader = fn(&HistoryRequest) -> Result<History, ReadError>;

#[derive(Default)]
struct DashboardState {
    #[cfg(target_os = "macos")]
    stats: Option<Arc<local::Foreground>>,
    #[cfg(all(debug_assertions, target_os = "macos"))]
    alpha: Option<agent_usage_monitor::alpha::Runtime>,
    // Only the isolated IPC benchmark supplies a reader. The application has no
    // file selection or clock override via the WebView or environment.
    history: Option<HistoryReader>,
    local: OnceLock<Option<DashboardData>>,
    sample: OnceLock<DashboardData>,
}

fn startup_state(candidate: bool) -> DashboardState {
    // Resolve the build identity before consulting any environment switch or
    // user data directory. Both local queries share this already-filled cell.
    if candidate {
        return DashboardState {
            #[cfg(target_os = "macos")]
            stats: Some(Arc::default()),
            local: OnceLock::from(Some(DashboardData::isolated())),
            ..DashboardState::default()
        };
    }
    DashboardState {
        #[cfg(all(debug_assertions, target_os = "macos"))]
        alpha: crate::alpha_desktop::launch().unwrap_or_else(|_| {
            eprintln!("隔离账本无法打开或已被占用，请检查隔离目录和存储状态。");
            std::process::exit(1);
        }),
        ..DashboardState::default()
    }
}

pub(crate) fn install(builder: Builder<Wry>, candidate: bool) -> Builder<Wry> {
    let state = startup_state(candidate);
    builder
        .manage(Arc::new(state))
        .invoke_handler(tauri::generate_handler![
            read_dashboard,
            read_sync_status,
            read_sample_preview,
            beta_status,
            beta_authorize_read,
            beta_preview_import,
            beta_confirm_import,
            beta_cancel_import,
            beta_read_receipt,
            beta_cancel_operation,
            beta_authorize_follow,
            beta_control_collection,
            beta_prepare_maintenance,
            beta_cancel_maintenance,
            beta_save_prices,
            beta_backfill,
            beta_backup,
            beta_restore,
            beta_rebuild,
            beta_rollback,
            beta_login_preference,
        ])
}

fn local_ledger_path(app: &AppHandle<Wry>) -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if std::env::var("AUM_SMOKE_TEST").as_deref() == Ok("1") {
        // Never fall back to the OS profile in a smoke run, even with a missing HOME.
        let home = PathBuf::from(std::env::var_os("HOME")?);
        if !home.is_absolute() {
            return None;
        }
        let relative = match std::env::consts::OS {
            "macos" => "Library/Application Support",
            "linux" => ".local/share",
            "windows" => "AppData/Local",
            _ => return None,
        };
        return Some(
            home.join(relative)
                .join(&app.config().identifier)
                .join(LEDGER_FILENAME),
        );
    }

    app.path()
        .app_local_data_dir()
        .ok()
        .map(|dir| dir.join(LEDGER_FILENAME))
}

impl DashboardState {
    fn local_data(&self, app: &AppHandle<Wry>) -> Result<&DashboardData, ReadError> {
        #[cfg(all(debug_assertions, target_os = "macos"))]
        if let Some(alpha) = &self.alpha {
            let path = alpha.ledger_path()?;
            return self
                .local
                .get_or_init(|| Some(DashboardData::new(path)))
                .as_ref()
                .ok_or(ReadError::LedgerUnavailable);
        }
        self.local
            .get_or_init(|| local_ledger_path(app).map(DashboardData::new))
            .as_ref()
            .ok_or(ReadError::LedgerUnavailable)
    }
}

fn require_empty(payload: &IpcRequest<'_>) -> Result<(), ReadError> {
    match payload.body() {
        InvokeBody::Json(value) if value.as_object().is_some_and(|args| args.is_empty()) => Ok(()),
        _ => Err(ReadError::InvalidRequest),
    }
}

// The operation is always the registered command name. Never let the
// renderer choose another route via a request field or a raw IPC payload.
fn beta_request(body: &InvokeBody) -> Result<serde_json::Value, ReadError> {
    let InvokeBody::Json(value) = body else {
        return Err(ReadError::InvalidRequest);
    };
    let request = value
        .as_object()
        .filter(|args| args.len() == 1)
        .and_then(|args| args.get("request"))
        .and_then(|request| request.as_object())
        .filter(|args| args.len() <= 6)
        .ok_or(ReadError::InvalidRequest)?;
    for (name, value) in request {
        let limit = if name == "document" { 1024 * 1024 } else { 128 };
        if name.len() > 32
            || !(value.is_boolean()
                || value.is_u64()
                || value.as_str().is_some_and(|s| s.len() <= limit))
        {
            return Err(ReadError::InvalidRequest);
        }
    }
    Ok(serde_json::Value::Object(request.clone()))
}

async fn invoke_beta(
    state: Arc<DashboardState>,
    command: &'static str,
    request: serde_json::Value,
) -> Result<serde_json::Value, ReadError> {
    #[cfg(all(debug_assertions, target_os = "macos"))]
    {
        let runtime = state
            .alpha
            .as_ref()
            .filter(|a| a.interactive())
            .ok_or(ReadError::LedgerUnavailable)?;
        // Cancellation never waits behind a blocking import or a busy DB.
        if command == "beta_cancel_operation" {
            return runtime.beta_command(command, request);
        }
        let task = runtime.queue_beta(command, request)?;
        tauri::async_runtime::spawn_blocking(move || {
            task(state.alpha.as_ref().ok_or(ReadError::LedgerUnavailable)?)
        })
        .await
        .map_err(|_| ReadError::LedgerUnavailable)?
    }
    #[cfg(not(all(debug_assertions, target_os = "macos")))]
    {
        let _ = (state, command, request);
        Err(ReadError::LedgerUnavailable)
    }
}

macro_rules! beta_commands {
    ($($name:ident),+ $(,)?) => {$(
        #[tauri::command]
        async fn $name(
            window:tauri::WebviewWindow<Wry>,
            payload:IpcRequest<'_>,
            state:State<'_,Arc<DashboardState>>,
        )->Result<serde_json::Value,ReadError>{
            if window.label()!="main" {return Err(ReadError::InvalidRequest);}
            #[cfg(target_os = "macos")]
            if state.stats.is_some() {
                return local::prices(window, stringify!($name), payload.body()).await;
            }
            let request=beta_request(payload.body())?;
            invoke_beta(Arc::clone(state.inner()),stringify!($name),request).await
        }
    )+};
}

beta_commands!(
    beta_status,
    beta_authorize_read,
    beta_preview_import,
    beta_confirm_import,
    beta_cancel_import,
    beta_read_receipt,
    beta_cancel_operation,
    beta_authorize_follow,
    beta_control_collection,
    beta_prepare_maintenance,
    beta_cancel_maintenance,
    beta_save_prices,
    beta_backfill,
    beta_backup,
    beta_restore,
    beta_rebuild,
    beta_rollback,
    beta_login_preference,
);

#[tauri::command]
fn read_sample_preview(
    payload: IpcRequest<'_>,
) -> Result<agent_usage_monitor::preview::review::Sample, ReadError> {
    require_empty(&payload)?;
    agent_usage_monitor::preview::review::sample().map_err(|_| ReadError::LedgerUnavailable)
}

#[tauri::command]
async fn read_sync_status(
    app: AppHandle<Wry>,
    payload: IpcRequest<'_>,
    state: State<'_, Arc<DashboardState>>,
) -> Result<SyncStatus, ReadError> {
    require_empty(&payload)?;
    let state = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(all(debug_assertions, target_os = "macos"))]
        if let Some(runtime) = state.alpha.as_ref().filter(|a| a.interactive()) {
            return runtime.beta_sync_status();
        }
        state.local_data(&app)?.read_sync_status()
    })
    .await
    .map_err(|_| ReadError::LedgerUnavailable)?
}

#[tauri::command]
async fn read_dashboard(
    app: AppHandle<Wry>,
    window: tauri::WebviewWindow<Wry>,
    payload: IpcRequest<'_>,
    state: State<'_, Arc<DashboardState>>,
) -> Result<serde_json::Value, ReadError> {
    if window.label() != "main" {
        return Err(ReadError::InvalidRequest);
    }
    let request = decode_request(payload.body())?;
    let state = Arc::clone(state.inner());
    let request = match request {
        #[cfg(target_os = "macos")]
        Read::Local(request) => return local::invoke(window, state, request).await,
        Read::Monitor(query) => {
            return tauri::async_runtime::spawn_blocking(move || state.read_monitor(query))
                .await
                .map_err(|_| ReadError::LedgerUnavailable)?;
        }
        Read::Legacy(request) => request,
    };
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(all(debug_assertions, target_os = "macos"))]
        if request.mode == Mode::Local
            && let Some(runtime) = state.alpha.as_ref().filter(|a| a.interactive())
        {
            return encode(runtime.beta_dashboard(&request)?);
        }
        let data = match request.mode {
            Mode::Local => state.local_data(&app)?,
            // The sample store is in memory and never resolves a user directory.
            Mode::Sample => state.sample.get_or_init(DashboardData::isolated),
        };
        encode(data.read(&request)?)
    })
    .await
    .map_err(|_| ReadError::LedgerUnavailable)?
}

fn encode(value: impl serde::Serialize) -> Result<serde_json::Value, ReadError> {
    serde_json::to_value(value).map_err(|_| ReadError::LedgerUnavailable)
}

impl DashboardState {
    fn read_monitor(&self, query: Query) -> Result<serde_json::Value, ReadError> {
        #[cfg(all(debug_assertions, target_os = "macos"))]
        if let Some(alpha) = &self.alpha {
            return match query {
                Query::Collection {} => {
                    let mut status = encode(alpha.collection()?)?;
                    if alpha.interactive() {
                        status["beta"] = serde_json::Value::Bool(true);
                    }
                    Ok(status)
                }
                Query::Live { scope } => encode(alpha.live(&scope)?),
                Query::History(request) => encode(alpha.history(&request)?),
            };
        }
        match query {
            Query::Collection {} => {
                let status = encode(Collection {
                    version: "0".into(),
                    ..Collection::default()
                })?;
                #[cfg(target_os = "macos")]
                if self.stats.is_some() {
                    let mut candidate = status;
                    candidate["localStats"] = serde_json::Value::Bool(true);
                    return Ok(candidate);
                }
                Ok(status)
            }
            Query::History(request) => {
                let read = self.history.ok_or(ReadError::LedgerUnavailable)?;
                encode(read(&request)?)
            }
            _ => Err(ReadError::LedgerUnavailable),
        }
    }
}

#[cfg(all(debug_assertions, target_os = "macos"))]
static POWER_TARGET: OnceLock<std::sync::Weak<DashboardState>> = OnceLock::new();

/// A native application menu action. This is never registered as a WebView
/// command and can only reach the already claimed synthetic worker.
#[cfg(all(debug_assertions, target_os = "macos"))]
pub(crate) fn control_collection(app: &AppHandle<Wry>, id: &str) -> Option<bool> {
    let state = app.state::<Arc<DashboardState>>();
    let runtime = state.alpha.as_ref()?;
    match id {
        "aum-pause" => runtime.pause_collection(),
        "aum-resume" => runtime.resume_collection(),
        "aum-refresh" => runtime.refresh_collection(),
        _ => return None,
    }
    Some(runtime.collection_paused())
}

#[cfg(all(debug_assertions, target_os = "macos"))]
pub(crate) fn probe_live() -> Option<agent_usage_monitor::monitor::LiveView> {
    use agent_usage_monitor::monitor::{Range, Scope};
    let state = POWER_TARGET.get()?.upgrade()?;
    state
        .alpha
        .as_ref()?
        .live(&Scope {
            range: Range::Last24h,
            zone: "UTC".into(),
            source: None,
            model: None,
        })
        .ok()
}

#[cfg(all(debug_assertions, target_os = "macos"))]
pub extern "C" fn power_changed(sleeping: bool) {
    if let Some(state) = POWER_TARGET.get().and_then(std::sync::Weak::upgrade)
        && let Some(runtime) = &state.alpha
    {
        runtime.set_sleeping(sleeping);
    }
}

#[cfg(all(debug_assertions, target_os = "macos"))]
pub fn observe_power(app: &AppHandle<Wry>) {
    unsafe extern "C" {
        fn aum_power_start(receive: extern "C" fn(bool));
    }
    let state = app.state::<Arc<DashboardState>>();
    if state.alpha.is_some() && POWER_TARGET.set(Arc::downgrade(&state)).is_ok() {
        // SAFETY: called on AppKit's main thread; the callback owns no borrowed state.
        unsafe { aum_power_start(power_changed) };
    }
}

#[cfg(all(debug_assertions, target_os = "macos"))]
pub fn stop(app: &AppHandle<Wry>) {
    unsafe extern "C" {
        fn aum_power_stop();
    }
    // SAFETY: RunEvent::Exit runs on the same AppKit thread as registration.
    unsafe { aum_power_stop() };
    if let Some(runtime) = &app.state::<Arc<DashboardState>>().alpha {
        if std::env::var("AUM_SMOKE_TEST").as_deref() == Ok("1")
            && std::env::var("AUM_SMOKE_SCENARIO").as_deref() == Ok("lifecycle")
            && std::env::var("AUM_SMOKE_DRAIN").as_deref() == Ok("1")
        {
            runtime.request_stop();
            println!("lifecycle:stopping");
        }
        runtime.stop();
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn cancel_foreground(app: &AppHandle<Wry>) {
    if let Some(state) = app.try_state::<Arc<DashboardState>>()
        && let Some(foreground) = &state.stats
    {
        foreground.cancel_visible();
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn cancel_all_reads(app: &AppHandle<Wry>) {
    if let Some(state) = app.try_state::<Arc<DashboardState>>()
        && let Some(foreground) = &state.stats
    {
        foreground.cancel(None);
    }
}

#[cfg(target_os = "macos")]
mod local {
    use super::{
        Arc, CANDIDATE_IDENTIFIER, DashboardState, Deserialize, Manager, ReadError, Wry, encode,
    };
    use agent_usage_monitor::discovery::snapshot::{self, Client};
    use std::{
        num::NonZeroU32,
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };
    use tauri::ipc::InvokeBody;

    const SOURCES: [&str; 3] = ["kimi", "codex", "antigravity_app"];

    fn source_icons() -> serde_json::Value {
        unsafe extern "C" {
            fn aum_source_icon(index: usize, output: *mut u8, capacity: usize) -> usize;
        }
        let mut icons = serde_json::Map::new();
        let mut bytes = vec![0u8; 32 * 1024];
        // Indices follow SOURCES. No paths, IDs or image data come from JS.
        for (index, source) in SOURCES.iter().enumerate() {
            // SAFETY: the native adapter copies at most capacity bytes into
            // the owned buffer synchronously and retains no pointers.
            let n = unsafe { aum_source_icon(index, bytes.as_mut_ptr(), bytes.len()) };
            if n > 0
                && let Some(data) = bytes.get(..n)
                && let Ok(png) = std::str::from_utf8(data)
            {
                icons.insert((*source).to_owned(), png.into());
            }
        }
        serde_json::Value::Object(icons)
    }

    #[derive(Deserialize)]
    #[serde(tag = "query", rename_all = "camelCase", deny_unknown_fields)]
    pub(super) enum Request {
        #[serde(rename = "localIcons")]
        Icons {},
        #[serde(rename = "localHistory")]
        History { id: NonZeroU32, source: Client },
        #[serde(rename = "localOverview")]
        Overview {
            id: NonZeroU32,
            #[serde(rename = "menuTicket")]
            menu_ticket: Option<NonZeroU32>,
        },
        #[serde(rename = "localCached")]
        Cached {},
        #[serde(rename = "localProgress")]
        Progress { id: NonZeroU32 },
        #[serde(rename = "localClear")]
        Clear {},
        #[serde(rename = "localCancel")]
        Cancel { id: NonZeroU32 },
        #[serde(rename = "localMenu")]
        Menu {
            busy: bool,
            sources: u8,
            output: Option<String>,
            detail: Option<crate::candidate_menu::MenuDetail>,
        },
    }

    pub(super) fn decode(value: &serde_json::Value) -> Result<Request, ReadError> {
        // The offline reader supports more clients. Only accept the candidate's
        // source strings here, including rejecting Serde's tagged-object form.
        if value
            .get("source")
            .is_some_and(|v| v.as_str().is_none_or(|s| !SOURCES.contains(&s)))
        {
            return Err(ReadError::InvalidRequest);
        }
        if value.get("menuTicket").is_some_and(|v| !v.is_u64()) {
            return Err(ReadError::InvalidRequest);
        }
        let request = Request::deserialize(value).map_err(|_| ReadError::InvalidRequest)?;
        if let Request::Menu {
            sources,
            output,
            detail,
            ..
        } = &request
            && (usize::from(*sources) > SOURCES.len()
                || value.get("output").is_none()
                // A supplied detail must be a complete numeric aggregate.
                // Option fields alone would accept omitted values or null.
                || value.get("detail").is_some_and(|raw| {
                    raw.as_object().is_none_or(|obj| obj.len() != 6 + usize::from(obj.contains_key("content"))
                        + usize::from(obj.contains_key("estimate"))
                        || ["content", "estimate"].iter().any(|key| obj.get(*key).is_some_and(|v| !v.is_object())))
                        || output.is_none()
                        || detail.as_ref().is_none_or(|d| !d.valid(*sources))
                })
                || output.as_deref().is_some_and(|s| {
                    *sources == 0
                        || s.is_empty()
                        || s.len() > 39
                        || (s.len() > 1 && s.starts_with('0'))
                        || !s.bytes().all(|b| b.is_ascii_digit())
                        || s.parse::<u128>().is_err()
                }))
        {
            return Err(ReadError::InvalidRequest);
        }
        Ok(request)
    }

    #[derive(Default)]
    pub(super) struct Foreground {
        current: Mutex<Option<ActiveRead>>,
        cache: snapshot::CandidateCache,
        icons: std::sync::OnceLock<serde_json::Value>,
    }
    struct ActiveRead {
        id: NonZeroU32,
        cancelled: Arc<AtomicBool>,
        menu: bool,
        progress: snapshot::Overview,
    }

    // Keep the slot occupied until the blocking worker has actually exited.
    // Cleanup also runs on early return, panic or a dropped future.
    struct Lease {
        owner: Arc<Foreground>,
        cancelled: Arc<AtomicBool>,
    }
    impl Drop for Lease {
        fn drop(&mut self) {
            if let Ok(mut slot) = self.owner.current.lock() {
                *slot = None;
            }
        }
    }
    impl Foreground {
        fn begin(self: &Arc<Self>, id: NonZeroU32, menu: bool) -> Result<Lease, ReadError> {
            let mut slot = self
                .current
                .lock()
                .map_err(|_| ReadError::LedgerUnavailable)?;
            if slot.is_some() {
                return Err(ReadError::LedgerUnavailable);
            }
            let cancelled = Arc::new(AtomicBool::new(false));
            *slot = Some(ActiveRead {
                id,
                menu,
                progress: snapshot::Overview::default(),
                cancelled: Arc::clone(&cancelled),
            });
            Ok(Lease {
                owner: Arc::clone(self),
                cancelled,
            })
        }

        fn publish(&self, token: &Arc<AtomicBool>, snapshot: &snapshot::Snapshot) {
            if let Ok(mut slot) = self.current.lock()
                && let Some(active) = slot.as_mut()
                && !active.menu
                && Arc::ptr_eq(token, &active.cancelled)
                && !token.load(Ordering::Acquire)
            {
                let dest = match snapshot.source {
                    Client::Codex => &mut active.progress.codex,
                    Client::Kimi => &mut active.progress.kimi,
                    Client::AntigravityApp => &mut active.progress.antigravity_app,
                    Client::AntigravityIde => return,
                };
                *dest = Some(snapshot.clone());
            }
        }

        // Drain once and only for the visible batch that produced the data.
        fn take_progress(&self, id: NonZeroU32) -> snapshot::Overview {
            if let Ok(mut slot) = self.current.lock()
                && let Some(active) = slot.as_mut()
                && id == active.id
                && !active.menu
                && !active.cancelled.load(Ordering::Acquire)
            {
                return std::mem::take(&mut active.progress);
            }
            snapshot::Overview::default()
        }

        pub(super) fn cancel(&self, id: Option<NonZeroU32>) -> bool {
            if let Ok(slot) = self.current.lock()
                && let Some(active) = &*slot
                && id.is_none_or(|id| id == active.id)
            {
                active.cancelled.store(true, Ordering::Release);
                return true;
            }
            false
        }

        pub(super) fn cancel_visible(&self) {
            if let Ok(slot) = self.current.lock()
                && let Some(active) = &*slot
                && !active.menu
            {
                active.cancelled.store(true, Ordering::Release);
            }
        }
    }

    fn permitted(identifier: &str, label: &str, url: &tauri::Url) -> bool {
        identifier == CANDIDATE_IDENTIFIER
            && label == "main"
            && url.scheme() == "tauri"
            && url.host_str() == Some("localhost")
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(url.path(), "" | "/" | "/index.html")
    }

    // The candidate has no ledger owner. Only the two already scoped price
    // operations accept its versioned, fixed-location preference protocol.
    pub(super) async fn prices(
        window: tauri::WebviewWindow<Wry>,
        command: &'static str,
        payload: &InvokeBody,
    ) -> Result<serde_json::Value, ReadError> {
        if !matches!(command, "beta_status" | "beta_save_prices")
            || !permitted(
                &window.app_handle().config().identifier,
                window.label(),
                &window.url().map_err(|_| ReadError::InvalidRequest)?,
            )
            || (command == "beta_save_prices"
                && (!window.is_visible().unwrap_or(false) || window.is_minimized().unwrap_or(true)))
        {
            return Err(ReadError::InvalidRequest);
        }
        let InvokeBody::Json(data) = payload else {
            return Err(ReadError::InvalidRequest);
        };
        let req = data
            .as_object()
            .filter(|obj| obj.len() == 1)
            .and_then(|obj| obj.get("request"))
            .filter(|v| v.is_object())
            .ok_or(ReadError::InvalidRequest)?
            .clone();
        tauri::async_runtime::spawn_blocking(move || {
            let home = std::env::home_dir().ok_or(ReadError::LedgerUnavailable)?;
            Ok(agent_usage_monitor::local_prices::candidate_prices(
                &home, command, req,
            ))
        })
        .await
        .map_err(|_| ReadError::LedgerUnavailable)?
    }

    pub(super) async fn invoke(
        window: tauri::WebviewWindow<Wry>,
        state: Arc<DashboardState>,
        request: Request,
    ) -> Result<serde_json::Value, ReadError> {
        let foreground = state.stats.as_ref().ok_or(ReadError::InvalidRequest)?;
        // Reserve before the first main-thread round trip. A hide or cancel
        // during URL / visibility checks must invalidate this read as well.
        let from_menu = match &request {
            Request::Overview {
                menu_ticket: Some(ticket),
                ..
            } => {
                if !crate::candidate_menu::claim_refresh(ticket.get()) {
                    return Err(ReadError::InvalidRequest);
                }
                true
            }
            _ => false,
        };
        let lease = match &request {
            Request::History { id, .. } | Request::Overview { id, .. } => {
                Some(foreground.begin(*id, from_menu)?)
            }
            _ => None,
        };
        let url = window.url().map_err(|_| ReadError::InvalidRequest)?;
        if !permitted(
            &window.app_handle().config().identifier,
            window.label(),
            &url,
        ) {
            return Err(ReadError::InvalidRequest);
        }
        let visible = || {
            matches!(window.is_visible(), Ok(true)) && matches!(window.is_minimized(), Ok(false))
        };
        let source = match request {
            Request::Cached {} => {
                if !visible() {
                    return Err(ReadError::InvalidRequest);
                }
                let owner = Arc::clone(foreground);
                return tauri::async_runtime::spawn_blocking(move || {
                    let home = std::env::home_dir().ok_or(ReadError::LedgerUnavailable)?;
                    encode(owner.cache.preview(&home))
                })
                .await
                .map_err(|_| ReadError::LedgerUnavailable)?;
            }
            Request::Progress { id } => {
                if !visible() {
                    return Err(ReadError::InvalidRequest);
                }
                return encode(foreground.take_progress(id));
            }
            Request::Clear {} => {
                if !visible() {
                    return Err(ReadError::InvalidRequest);
                }
                let slot = foreground
                    .current
                    .lock()
                    .map_err(|_| ReadError::LedgerUnavailable)?;
                // Cancellation can be acknowledged before the blocked worker
                // exits. Invalidate even then. Cache epochs reject its writes.
                if let Some(active) = slot.as_ref() {
                    active.cancelled.store(true, Ordering::Release);
                }
                let home = std::env::home_dir().ok_or(ReadError::LedgerUnavailable)?;
                return encode(foreground.cache.clear(&home));
            }
            Request::Icons {} => {
                let owner = Arc::clone(foreground);
                return tauri::async_runtime::spawn_blocking(move || {
                    owner.icons.get_or_init(source_icons).clone()
                })
                .await
                .map_err(|_| ReadError::LedgerUnavailable);
            }
            Request::Menu {
                busy,
                sources,
                output,
                detail,
            } => {
                return encode(crate::candidate_menu::summary(
                    window.app_handle(),
                    busy,
                    sources,
                    output.as_deref(),
                    detail.as_ref(),
                ));
            }
            Request::Cancel { id } => return encode(foreground.cancel(Some(id))),
            Request::History { source, .. } => Some(source),
            Request::Overview { .. } => None,
        };
        let lease = lease.ok_or(ReadError::InvalidRequest)?;
        if (!from_menu && !visible()) || lease.cancelled.load(Ordering::Acquire) {
            return Err(ReadError::InvalidRequest);
        }
        tauri::async_runtime::spawn_blocking(move || {
            let home = std::env::home_dir().ok_or(ReadError::LedgerUnavailable)?;
            let encoded = if let Some(source) = source {
                encode(
                    lease
                        .owner
                        .cache
                        .read(&home, source, &lease.cancelled)
                        .map_err(|_| ReadError::LedgerUnavailable)?,
                )?
            } else {
                encode(
                    lease
                        .owner
                        .cache
                        .overview(&home, &lease.cancelled, |value| {
                            lease.owner.publish(&lease.cancelled, value);
                        })
                        .map_err(|_| ReadError::SnapshotExpired)?,
                )?
            };
            if lease.cancelled.load(Ordering::Acquire) {
                return Err(ReadError::SnapshotExpired);
            }
            Ok(encoded)
        })
        .await
        .map_err(|_| ReadError::LedgerUnavailable)?
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn candidate_main_local_document_only() {
            let local = tauri::Url::parse("tauri://localhost/index.html").unwrap();
            assert!(permitted(CANDIDATE_IDENTIFIER, "main", &local));
            assert!(!permitted("other", "main", &local));
            assert!(!permitted(CANDIDATE_IDENTIFIER, "auxiliary", &local));
            for other in [
                "https://localhost",
                "tauri://example",
                "tauri://localhost/other",
                "tauri://localhost:82/",
            ] {
                assert!(!permitted(
                    CANDIDATE_IDENTIFIER,
                    "main",
                    &tauri::Url::parse(other).unwrap()
                ));
            }
        }

        #[test]
        fn progress_is_consumed_once_by_its_foreground_read_only() {
            let owner = Arc::new(Foreground::default());
            let id = NonZeroU32::new(1).unwrap();
            let lease = owner.begin(id, false).unwrap();
            let result = snapshot::Snapshot {
                source: Client::Codex,
                as_of_ms: 42,
                coverage: Default::default(),
                fields: vec![],
                days: vec![],
                history: None,
            };
            owner.publish(&lease.cancelled, &result);
            assert!(
                owner
                    .take_progress(NonZeroU32::new(2).unwrap())
                    .codex
                    .is_none()
            );
            assert_eq!(owner.take_progress(id).codex.unwrap().as_of_ms, 42);
            assert!(owner.take_progress(id).codex.is_none());
            owner.publish(&lease.cancelled, &result);
            owner.cancel_visible();
            assert!(owner.take_progress(id).codex.is_none());
            drop(lease);
            let menu = owner.begin(id, true).unwrap();
            owner.publish(&menu.cancelled, &result);
            assert!(owner.take_progress(id).codex.is_none());
        }

        #[test]
        fn only_matching_cancel_or_native_close_stops_active_worker() {
            let foreground = Arc::new(Foreground::default());
            let one = NonZeroU32::new(1).unwrap();
            let two = NonZeroU32::new(2).unwrap();
            let held = foreground.begin(one, false).unwrap();
            assert!(!foreground.cancel(Some(two)));
            assert!(!held.cancelled.load(Ordering::Acquire));
            assert!(foreground.begin(two, true).is_err());
            assert!(foreground.cancel(Some(one)));
            assert!(held.cancelled.load(Ordering::Acquire));
            assert!(foreground.begin(two, false).is_err());
            drop(held);
            let next = foreground.begin(two, true).unwrap();
            foreground.cancel_visible();
            assert!(!next.cancelled.load(Ordering::Acquire));
            assert!(!foreground.cancel(Some(one)));
            assert!(foreground.cancel(None));
            assert!(next.cancelled.load(Ordering::Acquire));
        }
    }
}

enum Read {
    #[cfg(target_os = "macos")]
    Local(local::Request),
    Legacy(Request),
    Monitor(Query),
}

fn decode_request(body: &InvokeBody) -> Result<Read, ReadError> {
    let InvokeBody::Json(payload) = body else {
        return Err(ReadError::InvalidRequest);
    };
    let request = payload
        .as_object()
        .filter(|args| args.len() == 1)
        .and_then(|args| args.get("request"))
        .filter(|request| request.is_object())
        .ok_or(ReadError::InvalidRequest)?;
    if request
        .get("snapshot")
        .is_some_and(|snapshot| !snapshot.is_null() && !snapshot.is_object())
    {
        return Err(ReadError::InvalidRequest);
    }
    if request.get("query").is_some() {
        #[cfg(target_os = "macos")]
        if matches!(
            request["query"].as_str(),
            Some(
                "localHistory"
                    | "localOverview"
                    | "localCancel"
                    | "localMenu"
                    | "localIcons"
                    | "localCached"
                    | "localProgress"
                    | "localClear"
            )
        ) {
            return local::decode(request).map(Read::Local);
        }
        return Query::deserialize(request)
            .map(Read::Monitor)
            .map_err(|_| ReadError::InvalidRequest);
    }
    let request = Request::deserialize(request).map_err(|_| ReadError::InvalidRequest)?;
    if request.page == 0 {
        return Err(ReadError::InvalidRequest);
    }
    Ok(Read::Legacy(request))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_candidate_never_resolves_a_profile_or_starts_a_collector() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../packaging/macos.json")).unwrap();
        assert_eq!(config["identifier"], CANDIDATE_IDENTIFIER);
        let state = startup_state(true);
        let local = state.local.get().unwrap().as_ref().unwrap();
        assert_eq!(
            local.read_sync_status().unwrap(),
            SyncStatus::NotInitialized
        );
        assert_eq!(
            state.read_monitor(Query::Collection {}).unwrap()["enabled"],
            false
        );
        assert!(state.history.is_none());
        #[cfg(target_os = "macos")]
        {
            assert_eq!(
                state.read_monitor(Query::Collection {}).unwrap()["localStats"],
                true
            );
            let normal = DashboardState::default();
            assert!(normal.stats.is_none());
            assert!(
                normal
                    .read_monitor(Query::Collection {})
                    .unwrap()
                    .get("localStats")
                    .is_none()
            );
        }
        #[cfg(all(debug_assertions, target_os = "macos"))]
        assert!(state.alpha.is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn local_history_only_accepts_supported_sources_and_full_reads() {
        use serde_json::json;
        let decode = |request| decode_request(&InvokeBody::Json(json!({"request":request})));
        let full = json!({"query":"localHistory","id":42,"source":"codex"});
        for source in ["kimi", "codex", "antigravity_app"] {
            let mut request = full.clone();
            request["source"] = json!(source);
            assert!(matches!(decode(request), Ok(Read::Local(_))));
        }
        for limit in [8, 32] {
            let sample = json!({"query":"localSnapshot","id":1,"source":"kimi","limit":limit});
            assert!(decode(sample).is_err());
        }
        for (key, value) in [
            ("home", json!("/")),
            ("path", json!("/")),
            ("days", json!(10)),
            ("source", json!("antigravity_ide")),
            ("source", json!("other")),
            ("source", json!({"kimi":null})),
            ("id", json!(0)),
            ("id", json!(-1)),
            ("id", json!("1")),
            ("id", json!(4294967296u64)),
            ("limit", json!(8)),
            ("limit", json!(32)),
            ("limit", json!("all")),
        ] {
            let mut request = full.clone();
            request[key] = value;
            assert!(decode(request).is_err());
        }
        assert!(matches!(
            decode(json!({"query":"localCancel","id":1})),
            Ok(Read::Local(_))
        ));
        assert!(decode(json!({"query":"localCancel","id":1,"source":"codex"})).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn overview_and_clear_reject_arbitrary_commands_paths_and_invalid_grants() {
        use serde_json::json;
        let decode = |request| decode_request(&InvokeBody::Json(json!({"request":request})));
        for valid in [
            json!({"query":"localOverview","id":1}),
            json!({"query":"localOverview","id":1,"menuTicket":23}),
            json!({"query":"localClear"}),
            json!({"query":"localCached"}),
            json!({"query":"localProgress","id":42}),
        ] {
            assert!(matches!(decode(valid.clone()), Ok(Read::Local(_))));
            for key in ["path", "command", "url", "source"] {
                let mut invalid = valid.clone();
                invalid[key] = json!("codex");
                assert!(decode(invalid).is_err());
            }
        }
        for invalid in [
            json!({"query":"localTiming","action":"connect"}),
            json!({"query":"localHistory","id":1,"source":"codex","menuTicket":1}),
            json!({"query":"localProgress","id":0}),
            json!({"query":"localProgress","id":1,"path":"/tmp"}),
            json!({"query":"localCached","source":"kimi"}),
            json!({"query":"localOverview","id":0}),
            json!({"query":"localOverview","id":1,"menuTicket":0}),
            json!({"query":"localOverview","id":1,"menuTicket":null}),
            json!({"query":"localOverview","id":1,"menuTicket":4294967296u64}),
        ] {
            assert!(decode(invalid).is_err());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn local_icons_only_accepts_a_fixed_no_argument_request() {
        use serde_json::json;
        let decode = |request| decode_request(&InvokeBody::Json(json!({"request":request})));
        assert!(matches!(
            decode(json!({"query":"localIcons"})),
            Ok(Read::Local(local::Request::Icons {}))
        ));
        for key in ["path", "source", "bundle", "id", "url"] {
            assert!(decode(json!({"query":"localIcons",(key):"codex"})).is_err());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn local_menu_accepts_aggregates_for_up_to_three_sources() {
        use serde_json::json;
        let decode = |request| decode_request(&InvokeBody::Json(json!({"request":request})));
        let menu =
            json!({"query":"localMenu","busy":false,"sources":3,"output":"9007199254740993"});
        assert!(matches!(decode(menu.clone()), Ok(Read::Local(_))));
        let mut detailed = menu.clone();
        detailed["detail"] = json!({"cost": "1000", "speed": null, "priced": 1,
            "timed": 0, "records": 4, "minute": 1439});
        assert!(matches!(decode(detailed.clone()), Ok(Read::Local(_))));
        let mut timed = detailed.clone();
        timed["detail"]["estimate"] = json!({"speed":"791","timed":2,"records":2});
        assert!(matches!(decode(timed.clone()), Ok(Read::Local(_))));
        timed["detail"]["content"] = json!({"speed":"802","timed":1,"records":2});
        assert!(matches!(decode(timed.clone()), Ok(Read::Local(_))));
        for invalid in [
            json!(null),
            json!({"speed":"791","timed":2,"records":3}),
            json!({"speed":"791","timed":2,"records":2,"firstMs":"40"}),
        ] {
            timed["detail"]["estimate"] = invalid;
            assert!(decode(timed.clone()).is_err());
        }
        for (key, val) in [
            ("cost", json!("-1")),
            ("cost", json!("001")),
            ("cost", json!(1)),
            ("cost", json!(null)),
            ("speed", json!("9")),
            ("minute", json!(1440)),
            ("priced", json!(5)),
            ("records", json!(1)),
            ("timed", json!(1)),
            ("data", json!("x")),
        ] {
            let mut request = detailed.clone();
            request["detail"][key] = val;
            assert!(decode(request).is_err());
        }
        let mut hidden = detailed.clone();
        hidden["output"] = json!(null);
        assert!(decode(hidden).is_err());
        detailed["detail"].as_object_mut().unwrap().remove("speed");
        assert!(decode(detailed).is_err());
        for (key, val) in [
            ("path", json!("/")),
            ("sources", json!(4)),
            ("sources", json!(0)),
            ("output", json!("+3")),
            ("output", json!("001")),
            ("output", json!(1)),
            ("output", json!("999999999999999999999999999999999999999")),
            ("busy", json!(1)),
        ] {
            let mut request = menu.clone();
            request[key] = val;
            assert!(decode(request).is_err());
        }
    }
}
