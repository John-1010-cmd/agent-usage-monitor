mod dashboard_ipc;

#[cfg(all(debug_assertions, target_os = "macos"))]
fn check_rendered_dashboard(view: tauri::Webview, scenario: &'static str) {
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    const PROBE: &str = include_str!("dashboard_smoke.js");
    const PHASES: [&str; 12] = [
        "preview-open",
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

    fn wait_for_render(view: &tauri::Webview, script: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(view.window().is_visible(), Ok(true)) {
                let (tx, rx) = mpsc::channel();
                if view
                    .eval_with_callback(script, move |value| {
                        let _ = tx.send(value == "true");
                    })
                    .is_err()
                {
                    return false;
                }
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(true) => return true,
                    Ok(false) => (),
                    // A timed-out probe may still click; don't enqueue it again.
                    Err(_) => return false,
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }

    thread::spawn(move || {
        for phase in PHASES {
            if (!matches!(scenario, "rollout" | "meters")
                && matches!(phase, "local-codex" | "sample-codex-entry"))
                || (scenario != "nested" && matches!(phase, "local-kimi" | "sample-kimi-entry"))
            {
                continue;
            }
            let script = format!(r#"{PROBE}("{scenario}", "{phase}")"#);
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
    let builder = dashboard_ipc::install(tauri::Builder::default());

    #[cfg(all(debug_assertions, target_os = "macos"))]
    let builder = {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tauri::webview::PageLoadEvent;

        let scenario = match (
            std::env::var("AUM_SMOKE_TEST").as_deref(),
            std::env::var("AUM_SMOKE_SCENARIO").as_deref(),
        ) {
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

    builder
        .run(tauri::generate_context!())
        .expect("failed to run Agent Usage Monitor");
}
