use crate::window_lifecycle;
use std::{
    env,
    fs::{File, TryLockError},
    io::BufRead,
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use tauri::{Manager, Webview};

pub fn enabled() -> bool {
    env::var("AUM_SYNTHETIC_ALPHA").as_deref() == Ok("1")
}

static PENDING: Mutex<Option<(File, File)>> = Mutex::new(None);

pub fn prepare(guard: File, signal: File) {
    *PENDING.lock().unwrap() = Some((guard, signal));
}

struct Listener {
    _guard: File,
    worker: Mutex<Option<(mpsc::Sender<()>, thread::JoinHandle<()>)>>,
}

struct CollectionMenu {
    pause: tauri::menu::MenuItem<tauri::Wry>,
    resume: tauri::menu::MenuItem<tauri::Wry>,
    refresh: tauri::menu::MenuItem<tauri::Wry>,
}

impl CollectionMenu {
    fn install(app: &tauri::AppHandle) -> tauri::Result<()> {
        use tauri::menu::{Menu, MenuItem, Submenu};
        let pause = MenuItem::with_id(app, "aum-pause", "暂停采集", true, None::<&str>)?;
        let resume = MenuItem::with_id(app, "aum-resume", "恢复采集", false, None::<&str>)?;
        let refresh = MenuItem::with_id(app, "aum-refresh", "立即补扫", true, None::<&str>)?;
        let group = Submenu::with_items(app, "采集", true, &[&pause, &resume, &refresh])?;
        if let Some(menu) = app.menu() {
            menu.append(&group)?;
        } else {
            let menu = Menu::default(app)?;
            menu.append(&group)?;
            app.set_menu(menu)?;
        }
        app.manage(Self {
            pause,
            resume,
            refresh,
        });
        Ok(())
    }

    fn dispatch(app: &tauri::AppHandle, id: &str) -> tauri::Result<()> {
        if let Some(menu) = app.try_state::<Self>()
            && let Some(paused) = crate::dashboard_ipc::control_collection(app, id)
        {
            menu.pause.set_enabled(!paused)?;
            menu.resume.set_enabled(paused)?;
            menu.refresh.set_enabled(!paused)?;
        }
        Ok(())
    }
}

// The synthetic stdin driver exercises the installed menu items and the same
// dispatcher as RunEvent::MenuEvent. No collection command is exposed to JS.
pub fn probe_menu(view: &Webview, command: &str) -> bool {
    if !crate::alpha_desktop::is_probe() || env::var("AUM_SMOKE_MENU").as_deref() != Ok("1") {
        return false;
    }
    let command = command.to_owned();
    let (tx, rx) = mpsc::channel();
    let app = view.app_handle().clone();
    let dispatch = move || {
        let Some(menu) = app.try_state::<CollectionMenu>() else {
            return false;
        };
        let (item, paused) = match command.as_str() {
            "menu-pause" => (&menu.pause, true),
            "menu-resume" => (&menu.resume, false),
            "menu-refresh" => (&menu.refresh, false),
            _ => return false,
        };
        matches!(item.is_enabled(), Ok(true))
            && CollectionMenu::dispatch(&app, item.id().as_ref()).is_ok()
            && menu.pause.is_enabled().ok() == Some(!paused)
            && menu.resume.is_enabled().ok() == Some(paused)
            && menu.refresh.is_enabled().ok() == Some(!paused)
    };
    view.app_handle()
        .run_on_main_thread(move || {
            let _ = tx.send(dispatch());
        })
        .is_ok()
        && matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(true))
}

fn listen(app: &tauri::AppHandle) {
    let Some((guard, signal)) = PENDING.lock().unwrap().take() else {
        return;
    };
    let handle = app.clone();
    let (stop, quit) = mpsc::channel();
    let task = thread::spawn(move || {
        let mut active = false;
        loop {
            match signal.try_lock() {
                Ok(()) => {
                    if signal.unlock().is_err() {
                        break;
                    }
                    active = false;
                }
                Err(TryLockError::WouldBlock) if !active => {
                    active = true;
                    let target = handle.clone();
                    if handle
                        .run_on_main_thread(move || window_lifecycle::restore(&target))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(TryLockError::WouldBlock) => (),
                Err(_) => break,
            }
            if !matches!(
                quit.recv_timeout(Duration::from_millis(120)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                break;
            }
        }
    });
    app.manage(Listener {
        _guard: guard,
        worker: Mutex::new(Some((stop, task))),
    });
}

pub fn handle(app: &tauri::AppHandle, event: tauri::RunEvent) {
    use tauri::RunEvent;
    match event {
        RunEvent::Ready => {
            crate::dashboard_ipc::observe_power(app);
            if CollectionMenu::install(app).is_err() {
                eprintln!("合成采集菜单不可用。");
            }
            listen(app);
        }
        RunEvent::MenuEvent(event)
            if CollectionMenu::dispatch(app, event.id().as_ref()).is_err() =>
        {
            eprintln!("采集菜单状态更新失败，请查看看板上的采集状态。");
        }
        RunEvent::Exit => {
            if let Some(listener) = app.try_state::<Listener>()
                && let Some((stop, task)) = listener.worker.lock().unwrap().take()
            {
                let _ = stop.send(());
                let _ = task.join();
            }
            crate::dashboard_ipc::stop(app);
            if env::var("AUM_SMOKE_TEST").as_deref() == Ok("1")
                && env::var("AUM_SMOKE_SCENARIO").as_deref() == Ok("lifecycle")
            {
                println!("lifecycle:stopped");
            }
        }
        event => window_lifecycle::handle(app, &event),
    }
}

// Fixed native smoke actions in this process only; no external targets or selectors.
fn appkit_action(quit: bool) {
    use std::ffi::c_void;
    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }
    // The Tao callback lock is held inside run_on_main_thread. Enter the delegate
    // on a fresh main queue turn, outside any Tauri event dispatch.
    // SAFETY: callbacks have static lifetime, no borrowed context crosses the queue.
    unsafe {
        dispatch_async_f(
            &raw const _dispatch_main_q,
            std::ptr::null_mut(),
            if quit {
                perform::<true>
            } else {
                perform::<false>
            },
        );
    }
    extern "C" fn perform<const QUIT: bool>(_: *mut c_void) {
        use std::ffi::{c_char, c_void};
        type Id = *mut c_void;
        #[link(name = "objc")]
        unsafe extern "C" {
            fn objc_getClass(name: *const c_char) -> Id;
            fn sel_registerName(name: *const c_char) -> Id;
            fn objc_msgSend();
        }
        // SAFETY: AppKit runs on its main thread. The shared NSApplication and Tao's
        // delegate live through this call. Each selector uses its exact message ABI;
        // BOOL on macOS is signed char on Intel and bool on Apple Silicon.
        #[cfg(target_arch = "aarch64")]
        type Bool = bool;
        #[cfg(not(target_arch = "aarch64"))]
        type Bool = i8;
        unsafe {
            let get: unsafe extern "C" fn(Id, Id) -> Id =
                std::mem::transmute(objc_msgSend as *const ());
            let reopen: unsafe extern "C" fn(Id, Id, Id, Bool) -> Bool =
                std::mem::transmute(objc_msgSend as *const ());
            let app = get(
                objc_getClass(c"NSApplication".as_ptr()),
                sel_registerName(c"sharedApplication".as_ptr()),
            );
            if QUIT {
                let terminate: unsafe extern "C" fn(Id, Id, Id) =
                    std::mem::transmute(objc_msgSend as *const ());
                terminate(
                    app,
                    sel_registerName(c"terminate:".as_ptr()),
                    std::ptr::null_mut(),
                );
                return;
            }
            let delegate = get(app, sel_registerName(c"delegate".as_ptr()));
            if !delegate.is_null() {
                reopen(
                    delegate,
                    sel_registerName(c"applicationShouldHandleReopen:hasVisibleWindows:".as_ptr()),
                    app,
                    Bool::from(false),
                );
            }
        }
    }
}

fn until(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(40));
    }
    false
}

pub fn probe(view: Webview) {
    thread::spawn(move || {
        let window = view.window();
        let single = || view.app_handle().webview_windows().len() == 1;
        let hidden = || single() && matches!(window.is_visible(), Ok(false));
        if !single()
            || !crate::wait_for_render(
                &view,
                &format!(r#"{}("ready")"#, include_str!("alpha_smoke.js")),
            )
        {
            println!("lifecycle:failed:ready");
            return;
        }
        println!("lifecycle:ready");
        for command in std::io::stdin().lock().lines().map_while(Result::ok) {
            let ok = match command.as_str() {
                "close" => window.close().is_ok() && until(hidden),
                "hidden" => hidden(),
                "reopen" | "activated" => {
                    if command == "reopen" {
                        appkit_action(false);
                    }
                    until(|| {
                        single()
                            && matches!(window.is_visible(), Ok(true))
                            && matches!(window.is_minimized(), Ok(false))
                            && matches!(window.is_focused(), Ok(true))
                    })
                }
                "two" => crate::wait_for_render(
                    &view,
                    &format!(r#"{}("appended")"#, include_str!("alpha_smoke.js")),
                ),
                "freeze" => {
                    crate::wait_for_render(
                        &view,
                        r#"(() => {
                    const button = document.getElementById('alpha-freeze');
                    if (!button || button.disabled) return false;
                    window.__lifeRows = document.getElementById('alpha-rows').textContent;
                    button.click(); return true;
                })()"#,
                    ) && crate::wait_for_render(
                        &view,
                        "document.getElementById('alpha-freeze')?.getAttribute('aria-pressed') === 'true'",
                    )
                }
                "minimize" => {
                    window.minimize().is_ok()
                        && until(|| single() && matches!(window.is_minimized(), Ok(true)))
                }
                "minimized" => single() && matches!(window.is_minimized(), Ok(true)),
                "frozen" => crate::wait_for_render(
                    &view,
                    r#"!!document.getElementById('alpha-new') &&
                    document.getElementById('alpha-rows')?.textContent === window.__lifeRows &&
                    document.getElementById('alpha-records')?.textContent.trim() === '2' &&
                    document.querySelectorAll('#alpha-live [data-rate]').length === 1"#,
                ),
                "refresh" => crate::wait_for_render(
                    &view,
                    "(document.getElementById('alpha-refresh').click(), true)",
                ),
                "three" => crate::wait_for_render(
                    &view,
                    "document.getElementById('alpha-records')?.textContent.trim() === '3' && !document.getElementById('alpha-new')",
                ),
                "four" => crate::wait_for_render(
                    &view,
                    "document.getElementById('alpha-records')?.textContent.trim() === '4' && !document.querySelector('#alpha-live [data-rate]') && !!document.getElementById('alpha-live')",
                ),
                "drained" => crate::wait_for_render(
                    &view,
                    &format!(r#"{}("drained")"#, include_str!("alpha_smoke.js")),
                ),
                "quit" => {
                    appkit_action(true);
                    return;
                }
                _ => false,
            };
            if !ok {
                println!("lifecycle:failed");
                return;
            }
            println!("lifecycle:{command}");
        }
    });
}
