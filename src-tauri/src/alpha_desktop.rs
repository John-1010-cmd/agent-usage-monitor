use agent_usage_monitor::{
    alpha::{AlphaHome, Runtime},
    dashboard::ReadError,
};
use std::{
    env,
    path::PathBuf,
    sync::atomic::{AtomicI64, Ordering},
    time::{Duration, SystemTime},
};

static SMOKE_CLOCK: AtomicI64 = AtomicI64::new(1_735_689_600_500);

pub fn launch() -> Result<Option<Runtime>, ReadError> {
    if env::var_os("AUM_SYNTHETIC_ALPHA").is_none() {
        return Ok(None);
    }
    let unavailable = ReadError::LedgerUnavailable;
    let path = |key| env::var_os(key).map(PathBuf::from).ok_or(unavailable);
    if env::var("AUM_SYNTHETIC_ALPHA").as_deref() != Ok("1") {
        return Err(unavailable);
    }
    let (home, guard, signal) = AlphaHome::claim_desktop(
        &env::current_dir().map_err(|_| unavailable)?,
        &path("HOME")?,
        &path("CFFIXED_USER_HOME")?,
        &path("TMPDIR")?,
    )?;
    crate::desktop_lifecycle::prepare(guard, signal);
    if is_probe() {
        // In the menu scenario a normal timer tick must not mask a broken
        // refresh or resume. Startup still performs its first scan immediately.
        let interval = if env::var("AUM_SMOKE_MENU").as_deref() == Ok("1") {
            Duration::from_secs(600)
        } else {
            Duration::from_millis(120)
        };
        Runtime::start(home, || SMOKE_CLOCK.load(Ordering::Acquire), interval).map(Some)
    } else {
        Runtime::start(
            home,
            || {
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64)
            },
            Duration::from_secs(1),
        )
        .map(Some)
    }
}

pub fn is_probe() -> bool {
    env::var("AUM_SYNTHETIC_ALPHA").as_deref() == Ok("1")
        && env::var("AUM_SMOKE_TEST").as_deref() == Ok("1")
        && env::var("AUM_SMOKE_SCENARIO").as_deref() == Ok("alpha")
}

fn stats_probe() -> bool {
    is_probe() && env::var("AUM_SMOKE_LOCAL_STATS").as_deref() == Ok("1")
}

type StatsGuard = (AlphaHome, std::fs::File, std::fs::File);

pub fn stats_profile(
    mut context: tauri::Context<tauri::Wry>,
) -> (tauri::Context<tauri::Wry>, Option<StatsGuard>) {
    // The packaged candidate never opts into a debug driver, even if a
    // caller supplies the smoke environment. The standalone debug build
    // must verify the same home the read command actually resolves.
    let identifier = crate::dashboard_ipc::CANDIDATE_IDENTIFIER;
    if context.config().identifier == identifier || !stats_probe() {
        return (context, None);
    }
    let claim = || {
        let path = |key| env::var_os(key).map(PathBuf::from);
        let home = path("HOME")?;
        if env::home_dir()? != home {
            return None;
        }
        AlphaHome::claim_desktop(
            &env::current_dir().ok()?,
            &home,
            &path("CFFIXED_USER_HOME")?,
            &path("TMPDIR")?,
        )
        .ok()
    };
    let Some(guard) = claim() else {
        eprintln!("无法锁定本机统计的隔离测试目录。");
        std::process::exit(1);
    };
    context.config_mut().identifier = identifier.to_owned();
    (context, Some(guard))
}

const PROBE: &str = include_str!("alpha_smoke.js");

pub fn present_probe(view: &tauri::Webview) -> bool {
    view.with_webview(|window| {
        unsafe extern "C" {
            fn aum_alpha_present(view: *mut std::ffi::c_void);
        }
        // SAFETY: Tauri supplies our own live WKWebView on the main thread.
        unsafe { aum_alpha_present(window.inner()) };
    })
    .is_ok()
}

// Sample only after the original assertion has failed. Never echo JS output,
// identifiers, models, timestamps or source data in the test process.
fn timing_diagnostic(view: &tauri::Webview) {
    #[derive(serde::Deserialize, serde::Serialize)]
    struct Rendered {
        hidden: bool,
        panel: bool,
        rows: u32,
        rates: Vec<u8>,
        waiting: u32,
        unsupported: u32,
    }
    let runtime = crate::dashboard_ipc::probe_live().map(|live| {
        live.active
            .iter()
            .take(4)
            .map(|row| {
                serde_json::json!({
                    "source": row.source,
                    "ageMs": live.as_of_ms.saturating_sub(row.source_ms),
                    "readLagMs": row.observed_ms.saturating_sub(row.source_ms),
                    "rate": row.tok_s, "reason": row.reason,
                })
            })
            .collect::<Vec<_>>()
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let script = format!(r#"{PROBE}("timing-diagnostic")"#);
    let _ = view.eval_with_callback(script, move |value| {
        let _ = tx.send(serde_json::from_str::<Rendered>(&value).ok());
    });
    let rendered = rx.recv_timeout(Duration::from_millis(500)).ok().flatten();
    let report = serde_json::json!({
        "visible":view.window().is_visible().ok(), "runtime":runtime, "rendered": rendered,
    });
    println!("alpha:timing:{report}");
}

pub fn probe(view: tauri::Webview) {
    use std::io::BufRead;
    std::thread::spawn(move || {
        println!("alpha:loaded");
        let input = std::io::stdin();
        for command in input.lock().lines().map_while(Result::ok) {
            if command == "stats-empty"
                && view.window().title().ok().as_deref() != Some("Agent Usage Monitor")
            {
                println!("alpha:failed:{command}");
                break;
            }
            let wide =
                matches!(command.as_str(), "layout-wide" | "layout-wide-dark") && stats_probe();
            let layout = wide
                || matches!(
                    command.as_str(),
                    "layout-light" | "layout-dark" | "layout-narrow"
                );
            if layout {
                let dark = command.ends_with("-dark");
                let narrow = command == "layout-narrow";
                if view
                    .with_webview(move |window| {
                        unsafe extern "C" {
                            fn aum_alpha_appearance(
                                view: *mut std::ffi::c_void,
                                dark: bool,
                                narrow: bool,
                                wide: bool,
                            );
                        }
                        // SAFETY: only this isolated smoke window, on the main thread.
                        unsafe { aum_alpha_appearance(window.inner(), dark, narrow, wide) };
                    })
                    .is_err()
                {
                    println!("alpha:failed:{command}");
                    break;
                }
            }
            if command == "obscure" {
                if view.window().hide().is_err()
                    || !crate::wait_for_window_state(
                        &view,
                        "document.hidden && !document.getElementById('alpha-live')",
                        false,
                    )
                {
                    println!("alpha:failed:obscure");
                    break;
                }
                println!("alpha:ok:obscure");
                continue;
            }
            if command == "capture" {
                use std::os::{fd::IntoRawFd, unix::fs::OpenOptionsExt};
                let Ok(file) = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open("data/live.png")
                else {
                    break;
                };
                if view
                    .with_webview(move |window| {
                        unsafe extern "C" {
                            fn aum_alpha_snapshot(view: *mut std::ffi::c_void, fd: i32);
                        }
                        // SAFETY: Tauri supplies a live WKWebView on the main thread. The
                        // completion handler takes ownership of the file and closes it once.
                        unsafe {
                            aum_alpha_snapshot(window.inner(), file.into_raw_fd());
                        }
                    })
                    .is_err()
                {
                    break;
                }
                continue;
            }
            if stats_probe() {
                // The isolated driver can compare the status item against
                // synthetic constants. No collection, clock or ledger commands.
                let action = command.starts_with("stats-")
                    && command.len() <= 48
                    && command.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
                if !(layout || action) {
                    break;
                }
                let probe = include_str!("stats_smoke.js");
                let script = format!(r#"{probe}("{command}")"#);
                let passed = if command.starts_with("stats-menu-") {
                    crate::candidate_menu::verify_synthetic_summary(&view, &command)
                } else {
                    crate::wait_for_render(&view, &script)
                };
                if !passed {
                    println!("alpha:failed:{command}");
                    break;
                }
            } else if matches!(
                command.as_str(),
                "menu-pause" | "menu-resume" | "menu-refresh"
            ) {
                if !crate::desktop_lifecycle::probe_menu(&view, &command) {
                    println!("alpha:failed:{command}");
                    break;
                }
            } else if matches!(command.as_str(), "sleep" | "wake") {
                crate::dashboard_ipc::power_changed(command == "sleep");
            } else if let Some(ms) = command
                .strip_prefix("clock-")
                .and_then(|s| s.parse::<i64>().ok())
            {
                if !(1_735_689_600_000..1_800_000_000_000).contains(&ms) {
                    break;
                }
                SMOKE_CLOCK.store(ms, Ordering::Release);
            } else {
                if command.is_empty()
                    || command.len() > 48
                    || !command.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                {
                    break;
                }
                let script = if command.starts_with("connected-") {
                    let probe = include_str!("connected_smoke.js");
                    format!(r#"{probe}("{command}")"#)
                } else if matches!(command.as_str(), "review-open" | "review-check") {
                    let preview = include_str!("dashboard_smoke.js");
                    format!(r#"{preview}("alpha", "{command}")"#)
                } else {
                    format!(r#"{PROBE}("{command}")"#)
                };
                if !crate::wait_for_render(&view, &script) {
                    if matches!(
                        command.as_str(),
                        "trio" | "no-counter" | "pair" | "waiting" | "waiting-pair"
                    ) {
                        timing_diagnostic(&view);
                    }
                    println!("alpha:failed:{command}");
                    break;
                }
            }
            println!("alpha:ok:{command}");
        }
    });
}
