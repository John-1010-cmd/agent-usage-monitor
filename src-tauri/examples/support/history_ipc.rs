use crate::fixture::{self, GENERATION, NOW, SEED, START};
use agent_usage_monitor::{
    dashboard::ReadError,
    ledger::Ledger,
    monitor::{History, HistoryRequest},
};
use std::{
    env, fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{Manager, Webview, webview::PageLoadEvent};

// Use the application's command, decoder, blocking pool and serializer. Only the
// history reader is supplied here. Pin the legacy local store to unavailable so
// normal page startup cannot resolve a profile path even in a release build.
#[allow(dead_code)]
mod dashboard_ipc {
    include!("../../src/dashboard_ipc.rs");

    pub(super) fn isolated() -> Builder<Wry> {
        let state = DashboardState {
            history: Some(super::history),
            local: OnceLock::from(None),
            ..Default::default()
        };
        Builder::default()
            .manage(Arc::new(state))
            .invoke_handler(tauri::generate_handler![read_dashboard])
    }
}

static LEDGER: OnceLock<(PathBuf, u64, u64)> = OnceLock::new();
static QUERIES: AtomicUsize = AtomicUsize::new(0);

fn seed() {
    let root = env::current_dir().unwrap();
    let work = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".work");
    assert_eq!(root.parent(), Some(work.as_path()));
    assert!(
        root.file_name()
            .unwrap()
            .as_encoded_bytes()
            .starts_with(b"history-ipc-")
    );
    let home = root.join("home");
    let tmp = root.join("tmp");
    for (key, path) in [
        ("HOME", &home),
        ("CFFIXED_USER_HOME", &home),
        ("TMPDIR", &tmp),
    ] {
        assert_eq!(PathBuf::from(env::var_os(key).unwrap()), *path);
    }
    for path in [&root, &home, &tmp] {
        let meta = path.symlink_metadata().unwrap();
        assert!(meta.is_dir() && meta.mode() & 0o077 == 0);
        // SAFETY: geteuid has no arguments or preconditions.
        assert_eq!(meta.uid(), unsafe { libc::geteuid() });
    }
    // Never open an existing database. The launcher owns this single-use root.
    let data = root.join("data");
    fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
    let path = data.join("usage.sqlite3");
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    let started = Instant::now();
    fixture::seed(Ledger::open(&path).unwrap());
    let meta = path.symlink_metadata().unwrap();
    println!(
        "seed_ms={:.3} db_bytes={}",
        started.elapsed().as_secs_f64() * 1000.,
        meta.len()
    );
    LEDGER.set((path, meta.dev(), meta.ino())).unwrap();
}

fn history(request: &HistoryRequest) -> Result<History, ReadError> {
    if request != &fixture::request() {
        return Err(ReadError::InvalidRequest);
    }
    let (path, dev, ino) = LEDGER.get().ok_or(ReadError::LedgerUnavailable)?;
    let info = path
        .symlink_metadata()
        .map_err(|_| ReadError::LedgerUnavailable)?;
    if !info.is_file() || info.nlink() != 1 || (info.dev(), info.ino()) != (*dev, *ino) {
        return Err(ReadError::LedgerUnavailable);
    }
    let db = Ledger::open_dashboard_readonly(path)?.ok_or(ReadError::LedgerUnavailable)?;
    let view = db.history(request, NOW, GENERATION)?;
    QUERIES.fetch_add(1, Ordering::Relaxed);
    Ok(view)
}

#[derive(serde::Deserialize)]
struct Measurements {
    first: History,
    cold: f64,
    warmup: Vec<f64>,
    hot: Vec<f64>,
}

fn measure(view: &Webview) -> Result<Measurements, &'static str> {
    let probe = include_str!("history_ipc.js");
    view.eval(format!(
        "document.body.textContent = '正在测量十万条合成记录的历史查询耗时…'; \
         window.__historyResult = null; \
         {probe}.then(data => window.__historyResult = data, () => window.__historyResult = false);"
    ))
    .map_err(|_| "launch")?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(150) {
        thread::sleep(Duration::from_secs(1));
        let (tx, rx) = mpsc::channel();
        view.eval_with_callback("window.__historyResult", move |result| {
            let _ = tx.send(result);
        })
        .map_err(|_| "poll")?;
        let value = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "callback")?;
        if value != "null" {
            return serde_json::from_str(&value).map_err(|_| "reply");
        }
    }
    Err("timeout")
}

fn report(mut result: Measurements) -> i32 {
    assert_eq!(QUERIES.load(Ordering::Relaxed), 111);
    assert_eq!((result.warmup.len(), result.hot.len()), (10, 100));
    assert!(result.cold > 0. && result.warmup.iter().chain(&result.hot).all(|ms| *ms > 0.));
    fixture::verify(&result.first);
    println!(
        "cold_ms={:.3} digest={} summary={:?}",
        result.cold, result.first.snapshot.digest, result.first.summary
    );
    for (name, times) in [("warmup", &result.warmup), ("hot", &result.hot)] {
        print!("{name}_ms=");
        for time in times {
            print!(" {time:.3}");
        }
        println!();
    }
    result.hot.sort_unstable_by(f64::total_cmp);
    let p95 = result.hot[94];
    println!(
        "ipc_verified=111 rank=95 p95_ms={p95:.3} min_ms={:.3} max_ms={:.3} target_ms=500",
        result.hot[0], result.hot[99],
    );
    i32::from(p95 > 500.)
}

pub fn run() {
    seed();
    fixture::machine();
    println!(
        "ipc={GENERATION} app={} build=release-example arch={} sqlite={} seed={SEED} zone=Asia/Shanghai start_ms={START} now_ms={NOW} warmups=10 samples=100",
        env!("CARGO_PKG_VERSION"),
        env::consts::ARCH,
        rusqlite::version(),
    );
    let started = AtomicBool::new(false);
    dashboard_ipc::isolated()
        .on_page_load(move |view, page| {
            let url = page.url();
            if view.label() == "main"
                && matches!(page.event(), PageLoadEvent::Finished)
                && url.scheme() == "tauri"
                && url.host_str() == Some("localhost")
                && matches!(url.path(), "" | "/" | "/index.html")
                && !started.swap(true, Ordering::Relaxed)
            {
                let view = view.clone();
                thread::spawn(move || {
                    let status = match measure(&view) {
                        Ok(data) => report(data),
                        Err(stage) => {
                            println!(
                                "ipc_failed={stage} completed={}",
                                QUERIES.load(Ordering::Relaxed)
                            );
                            1
                        }
                    };
                    view.app_handle().exit(status);
                });
            }
        })
        .run(tauri::generate_context!())
        .expect("isolated WebView failed");
}
