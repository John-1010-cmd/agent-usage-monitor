//! macOS window behavior only. Keep launch probes, collection and shutdown
//! workers in the separate debug-only lifecycle.
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};

pub fn restore(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let result = app
            .show()
            .and_then(|_| window.unminimize())
            .and_then(|_| window.show())
            .and_then(|_| window.set_focus());
        if result.is_err() {
            eprintln!("未能恢复主窗口。");
        }
    }
}

pub fn handle(app: &AppHandle, event: &RunEvent) {
    match event {
        RunEvent::Ready
            if app.config().identifier == crate::dashboard_ipc::CANDIDATE_IDENTIFIER =>
        {
            crate::candidate_menu::install(app);
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } if label == "main" => {
            crate::dashboard_ipc::cancel_foreground(app);
            if let Some(window) = app.get_webview_window("main") {
                api.prevent_close();
                if window.hide().is_err() {
                    eprintln!("未能隐藏主窗口。");
                }
            }
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Destroyed,
            ..
        } if label == "main" => {
            crate::candidate_menu::revoke_refresh();
            crate::dashboard_ipc::cancel_all_reads(app)
        }
        // Switching focus is routine during a long pass. Stop only when the
        // window actually goes away or the foreground task is cancelled.
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Focused(false) | WindowEvent::Resized(_),
            ..
        } if label == "main"
            && app.get_webview_window("main").is_some_and(|w| {
                matches!(w.is_visible(), Ok(false)) || matches!(w.is_minimized(), Ok(true))
            }) =>
        {
            crate::dashboard_ipc::cancel_foreground(app)
        }
        RunEvent::ExitRequested { .. } => {
            crate::candidate_menu::revoke_refresh();
            crate::dashboard_ipc::cancel_all_reads(app)
        }
        RunEvent::Exit => {
            crate::candidate_menu::remove();
            crate::dashboard_ipc::cancel_all_reads(app)
        }
        RunEvent::Reopen { .. } => restore(app),
        // Stopping a read never prevents Quit, even while hidden.
        _ => (),
    }
}
