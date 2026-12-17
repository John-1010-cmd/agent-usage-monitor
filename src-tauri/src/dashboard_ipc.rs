use agent_usage_monitor::{
    dashboard::{Mode, ReadError, Reply, Request, SyncStatus},
    dashboard_data::DashboardData,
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

#[derive(Default)]
struct DashboardState {
    local: OnceLock<Option<DashboardData>>,
    sample: OnceLock<DashboardData>,
}

pub(crate) fn install(builder: Builder<Wry>) -> Builder<Wry> {
    builder
        .manage(Arc::new(DashboardState::default()))
        .invoke_handler(tauri::generate_handler![
            read_dashboard,
            read_sync_status,
            read_sample_preview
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

#[tauri::command]
fn read_sample_preview(
    payload: IpcRequest<'_>,
) -> Result<agent_usage_monitor::preview::SamplePreview, ReadError> {
    require_empty(&payload)?;
    Ok(agent_usage_monitor::preview::sample())
}

#[tauri::command]
async fn read_sync_status(
    app: AppHandle<Wry>,
    payload: IpcRequest<'_>,
    state: State<'_, Arc<DashboardState>>,
) -> Result<SyncStatus, ReadError> {
    require_empty(&payload)?;
    let state = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || state.local_data(&app)?.read_sync_status())
        .await
        .map_err(|_| ReadError::LedgerUnavailable)?
}

#[tauri::command]
async fn read_dashboard(
    app: AppHandle<Wry>,
    payload: IpcRequest<'_>,
    state: State<'_, Arc<DashboardState>>,
) -> Result<Reply, ReadError> {
    let request = decode_request(payload.body())?;
    let state = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || {
        let data = match request.mode {
            Mode::Local => state.local_data(&app)?,
            // The sample store is in memory and never resolves a user directory.
            Mode::Sample => state
                .sample
                .get_or_init(|| DashboardData::new(PathBuf::new())),
        };
        data.read(&request)
    })
    .await
    .map_err(|_| ReadError::LedgerUnavailable)?
}

fn decode_request(body: &InvokeBody) -> Result<Request, ReadError> {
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
    let request = Request::deserialize(request).map_err(|_| ReadError::InvalidRequest)?;
    if request.page == 0 {
        return Err(ReadError::InvalidRequest);
    }
    Ok(request)
}
