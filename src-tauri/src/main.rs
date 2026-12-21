#[cfg(all(debug_assertions, target_os = "macos"))]
mod alpha_desktop;
#[cfg(target_os = "macos")]
mod candidate_menu;
mod dashboard_ipc;
#[cfg(all(debug_assertions, target_os = "macos"))]
mod desktop_lifecycle;
#[cfg(target_os = "macos")]
mod window_lifecycle;

#[cfg(all(debug_assertions, target_os = "macos"))]
fn check_rendered_dashboard(view: tauri::Webview, scenario: &'static str) {
    const PROBE: &str = include_str!("dashboard_smoke.js");
    const PHASES: [&str; 14] = [
        "preview-open",
        "review-open",
        "review-check",
        "preview-check",
        "start",
        "local-kimi",
        "sample-kimi-entry",
        "local-codex",
        "sample-codex-entry",
        "sample-all",
        "sample-kimi",
        "sample-codex",
        "sample-all-again",
        "return",
    ];

    if scenario == "lifecycle" {
        desktop_lifecycle::probe(view);
        return;
    }
    if scenario == "alpha" {
        alpha_desktop::probe(view);
        return;
    }
    run_phases(view, scenario, &PHASES, PROBE);
}

#[cfg(all(debug_assertions, target_os = "macos"))]
fn wait_for_render(view: &tauri::Webview, script: &str) -> bool {
    wait_for_window_state(view, script, true)
}

#[cfg(all(debug_assertions, target_os = "macos"))]
fn wait_for_window_state(view: &tauri::Webview, script: &str, visible: bool) -> bool {
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    // AppKit can report a completely occluded WKWebView as visible. The
    // dashboard intentionally suspends live rendering when document.hidden.
    // Only Alpha's synthetic driver may present its own window, once per
    // assertion, within the original deadline. Never click a hidden control.
    let restore = visible && alpha_desktop::is_probe();
    let guarded = restore.then(|| format!("document.hidden ? -1 : ({script})"));
    let script = guarded.as_deref().unwrap_or(script);
    let mut presented = false;
    while Instant::now() < deadline {
        let native = view.window().is_visible();
        let hidden = if matches!(native, Ok(actual) if actual == visible) {
            let (tx, rx) = mpsc::channel();
            if view
                .eval_with_callback(script, move |value| {
                    let _ = tx.send(value);
                })
                .is_err()
            {
                return false;
            }
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(value) if value == "true" => return true,
                Ok(value) => value == "-1",
                // A timed-out probe may still click; don't enqueue it again.
                Err(_) => return false,
            }
        } else {
            matches!(native, Ok(false))
        };
        if restore && hidden && !presented {
            if !alpha_desktop::present_probe(view) {
                return false;
            }
            presented = true;
            println!("alpha:presented");
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

#[cfg(all(debug_assertions, target_os = "macos"))]
fn run_phases(
    view: tauri::Webview,
    scenario: &'static str,
    phases: &'static [&'static str],
    probe: &'static str,
) {
    std::thread::spawn(move || {
        for &phase in phases {
            if (!matches!(scenario, "rollout" | "meters")
                && matches!(phase, "local-codex" | "sample-codex-entry"))
                || (scenario != "nested" && matches!(phase, "local-kimi" | "sample-kimi-entry"))
            {
                continue;
            }
            let script = format!(r#"{probe}("{scenario}", "{phase}")"#);
            if !wait_for_render(&view, &script) {
                println!("aum-smoke: {scenario}: failed at {phase}");
                return;
            }
        }
        if matches!(view.window().is_visible(), Ok(true)) {
            println!("aum-smoke: {scenario}: dashboard verified; visible=true");
        }
    });
}

fn main() {
    let context = tauri::generate_context!();
    // Only an isolated debug fixture can select the candidate's read path.
    // Keep its private directory lease alive until the event loop exits.
    #[cfg(all(debug_assertions, target_os = "macos"))]
    let (context, stats_home) = alpha_desktop::stats_profile(context);
    let candidate = context.config().identifier == dashboard_ipc::CANDIDATE_IDENTIFIER;
    // Tauri builds the application menu and About panel from PackageInfo.
    // Keep the separate productName build marker intact for candidate preflight.
    #[cfg(target_os = "macos")]
    let mut context = context;
    #[cfg(target_os = "macos")]
    if candidate {
        context.package_info_mut().name = "Agent Usage Monitor".into();
    }
    let builder = dashboard_ipc::install(tauri::Builder::default(), candidate);

    #[cfg(all(debug_assertions, target_os = "macos"))]
    let builder = if candidate && stats_home.is_none() {
        builder
    } else {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tauri::webview::PageLoadEvent;

        let scenario = match (
            std::env::var("AUM_SMOKE_TEST").as_deref(),
            std::env::var("AUM_SMOKE_SCENARIO").as_deref(),
        ) {
            (Ok("1"), Ok("alpha")) if alpha_desktop::is_probe() => Some("alpha"),
            (Ok("1"), Ok("lifecycle")) if desktop_lifecycle::enabled() => Some("lifecycle"),
            (Ok("1"), Ok("empty")) => Some("empty"),
            (Ok("1"), Ok("stored")) => Some("stored"),
            (Ok("1"), Ok("rollout")) => Some("rollout"),
            (Ok("1"), Ok("meters")) => Some("meters"),
            (Ok("1"), Ok("nested")) => Some("nested"),
            _ => None,
        };
        if let Some(scenario) = scenario {
            let started = AtomicBool::new(false);
            builder.on_page_load(move |webview, payload| {
                let url = payload.url();
                if webview.label() == "main"
                    && matches!(payload.event(), PageLoadEvent::Finished)
                    && url.scheme() == "tauri"
                    && url.host_str() == Some("localhost")
                    && matches!(url.path(), "" | "/" | "/index.html")
                    && !started.swap(true, Ordering::Relaxed)
                {
                    check_rendered_dashboard(webview.clone(), scenario);
                }
            })
        } else {
            builder
        }
    };

    let app = builder
        .build(context)
        .expect("failed to start Agent Usage Monitor");
    #[cfg(all(debug_assertions, target_os = "macos"))]
    let lifecycle = !candidate && desktop_lifecycle::enabled();
    app.run(move |_handle, _event| {
        #[cfg(target_os = "macos")]
        if candidate {
            window_lifecycle::handle(_handle, &_event);
        }
        #[cfg(all(debug_assertions, target_os = "macos"))]
        if lifecycle {
            desktop_lifecycle::handle(_handle, _event);
        }
    });
}
