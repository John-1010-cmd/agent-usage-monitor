mod connected;
use super::{AlphaHome, UNAVAILABLE, beta_input};
use crate::{
    beta::{Session, Start},
    beta_ingest::Workflow,
    catalog::Catalog,
    collector::Collector,
    dashboard::ReadError,
    ledger::{Ledger, history::bounds},
    live::Live,
    monitor::{
        Collection, History, HistoryRequest, LiveView, Phase, Problem, Scope, SourceProgress, Tool,
    },
    recent::RecentSamples,
};
use connected::Bridge;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

type Clock = dyn Fn() -> i64 + Send + Sync;

#[derive(Default)]
struct Published {
    status: Collection,
    live: Live,
    recent: RecentSamples,
    sleeping: bool,
    interrupted: bool,
    refresh_requested: bool,
}

impl Published {
    fn suspended(&self) -> bool {
        self.sleeping || self.status.paused
    }

    fn interrupt(&mut self) {
        self.live.interrupt();
        self.recent = RecentSamples::default();
        self.interrupted = true;
    }
}

struct Shared {
    connected: Option<Arc<Bridge>>,
    home: AlphaHome,
    database: std::path::PathBuf,
    desktop_samples: bool,
    generation: String,
    file: (u64, u64),
    clock: Arc<Clock>,
    view: Mutex<Published>,
    control: Condvar,
    cancelled: AtomicBool,
}

pub struct Runtime {
    shared: Arc<Shared>,
    task: Mutex<Option<JoinHandle<()>>>,
}

// The Beta integration exercise is available only in the claimed synthetic
// home. It has a separate store and must never fall back to the Alpha ledger.
enum Writer {
    Alpha(Ledger),
    Beta(Box<(Session, Workflow)>),
    Interactive(Arc<Bridge>),
}
impl Writer {
    fn select(home: &AlphaHome) -> Result<(Self, std::path::PathBuf), ReadError> {
        let (mode, interactive) = match std::env::var("AUM_SYNTHETIC_BETA").as_deref() {
            Err(std::env::VarError::NotPresent) => {
                return Ok((Self::Alpha(home.open_ledger()?), home.ledger_path()));
            }
            Ok("initialize") => (Start::Initialize, false),
            Ok("existing") => (Start::Existing, false),
            Ok("interactive-initialize") => (Start::Initialize, true),
            Ok("interactive-existing") => (Start::Existing, true),
            _ => return Err(UNAVAILABLE),
        };
        let root = &home.root;
        let base = Catalog {
            version: "beta-synthetic-v1".into(),
            ..Catalog::default()
        };
        let session =
            Session::open(&root.join("data/beta"), mode, &base).map_err(|_| UNAVAILABLE)?;
        let database = session
            .store()
            .data_directory()
            .map_err(|_| UNAVAILABLE)?
            .join("usage.sqlite3");
        if interactive {
            return Ok((
                Self::Interactive(Arc::new(Bridge::new(home, session, &base))),
                database,
            ));
        }
        let store = session.ready_store().map_err(|_| UNAVAILABLE)?;
        let mut workflow = beta_input::prepare(store, root)?;
        // The explicit demo flag covers these exact packaged bytes only.
        // Never accept a changed input, partial scan, or conflicting event.
        let cancel = AtomicBool::new(false);
        while let Some(group) = workflow
            .preview(
                store,
                &cancel,
                |file| beta_input::evidence(root, file),
                |_, _| {},
            )
            .map_err(|_| UNAVAILABLE)?
        {
            if group.reports().any(|(_, r)| {
                r.outcome != crate::sync::Outcome::ReadThrough || r.flagged_lines != 0
            }) {
                return Err(UNAVAILABLE);
            }
            group.confirm(&cancel).map_err(|_| UNAVAILABLE)?;
        }
        workflow.start_following().map_err(|_| UNAVAILABLE)?;
        Ok((Self::Beta(Box::new((session, workflow))), database))
    }
}

impl Runtime {
    pub fn start(
        home: AlphaHome,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
        interval: Duration,
    ) -> Result<Self, ReadError> {
        let (writer, database) = Writer::select(&home)?;
        // Scratch is optional. Keep exact replay protection in memory if unavailable.
        let live = home.live().unwrap_or_default();
        let metadata = fs::symlink_metadata(&database).map_err(|_| UNAVAILABLE)?;
        let generation = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| UNAVAILABLE)?
            .as_nanos()
            .to_string();
        // This switch is read only after AlphaHome claimed a private root.
        // It supplies neither client paths nor evidence about real software.
        let beta = !matches!(&writer, Writer::Alpha(_));
        let desktop_samples =
            beta || std::env::var("AUM_SYNTHETIC_ANTIGRAVITY").as_deref() == Ok("1");
        let mut sources = vec![];
        let mut tools = vec![Tool::Kimi, Tool::Codex];
        if desktop_samples {
            tools.extend([Tool::AntigravityApp, Tool::AntigravityIde]);
        }
        for source in tools {
            sources.push(SourceProgress {
                phase: Phase::Scanning,
                ..SourceProgress::idle(source)
            });
        }
        let shared = Arc::new(Shared {
            connected: match &writer {
                Writer::Interactive(bridge) => Some(Arc::clone(bridge)),
                _ => None,
            },
            home,
            database,
            desktop_samples,
            file: (metadata.dev(), metadata.ino()),
            generation,
            clock: if beta {
                Arc::new(|| 1_735_689_604_000)
            } else {
                Arc::new(clock)
            },
            view: Mutex::new(Published {
                live,
                status: Collection {
                    enabled: true,
                    paused: false,
                    prices: None,
                    version: "0".into(),
                    sources,
                },
                ..Published::default()
            }),
            control: Condvar::new(),
            cancelled: AtomicBool::new(false),
        });
        let runner = shared.clone();
        let task = thread::Builder::new()
            .name("alpha-collector".into())
            .spawn(move || {
                let result = match writer {
                    Writer::Alpha(db) => runner.run(db, interval),
                    Writer::Beta(state) => runner.run_beta(*state, interval),
                    Writer::Interactive(bridge) => runner.run_connected(&bridge, interval),
                };
                if result.is_err()
                    && let Ok(mut view) = runner.view.lock()
                {
                    view.live.reset();
                    view.recent = RecentSamples::default();
                    for source in &mut view.status.sources {
                        if source.source != Tool::Claude {
                            source.phase = Phase::Failed;
                            source.problem = Some(Problem::Storage);
                        }
                    }
                }
            })
            .map_err(|_| UNAVAILABLE)?;
        Ok(Self {
            shared,
            task: Mutex::new(Some(task)),
        })
    }

    pub fn ledger_path(&self) -> Result<std::path::PathBuf, ReadError> {
        if let Some(bridge) = &self.shared.connected {
            return bridge.path();
        }
        self.shared.check_store()?;
        Ok(self.shared.database.clone())
    }

    pub fn history(&self, request: &HistoryRequest) -> Result<History, ReadError> {
        if let Some(bridge) = &self.shared.connected {
            return bridge.history(request, (self.shared.clock)());
        }
        let path = self.ledger_path().map_err(|err| {
            if request.snapshot.is_some() {
                ReadError::SnapshotExpired
            } else {
                err
            }
        })?;
        let db = Ledger::open_dashboard_readonly(&path)?.ok_or(UNAVAILABLE)?;
        db.history(request, (self.shared.clock)(), &self.shared.generation)
    }

    pub fn collection(&self) -> Result<Collection, ReadError> {
        if let Some(bridge) = &self.shared.connected {
            return bridge.collection(self.collection_paused());
        }
        Ok(self
            .shared
            .view
            .lock()
            .map_err(|_| UNAVAILABLE)?
            .status
            .clone())
    }

    pub fn live(&self, scope: &Scope) -> Result<LiveView, ReadError> {
        let now = (self.shared.clock)();
        let (start, _) = bounds(scope, now)?;
        let view = self.shared.view.lock().map_err(|_| UNAVAILABLE)?;
        Ok(view.live.read(scope, start, now, &view.recent))
    }

    pub fn set_sleeping(&self, sleeping: bool) {
        if let Ok(mut view) = self.shared.view.lock()
            && !self.shared.cancelled.load(Ordering::Acquire)
        {
            view.sleeping = sleeping;
            view.interrupt();
            self.shared.control.notify_one();
        }
    }

    /// Manual pause is a process-local preference, independent of system sleep.
    /// An already started poll may finish its frozen input, but no online
    /// evidence from that poll can survive the interruption.
    pub fn pause_collection(&self) {
        self.set_paused(true);
    }

    pub fn resume_collection(&self) {
        self.set_paused(false);
    }

    fn set_paused(&self, paused: bool) {
        if let Ok(mut view) = self.shared.view.lock()
            && !self.shared.cancelled.load(Ordering::Acquire)
            && view.status.paused != paused
        {
            view.status.paused = paused;
            view.interrupt();
            self.shared.control.notify_one();
        }
    }

    pub fn collection_paused(&self) -> bool {
        self.shared.view.lock().is_ok_and(|view| view.status.paused)
    }

    /// Coalesce requests for an early incremental poll. The writer alone
    /// reads the roots. A suspended writer always catches up on resume.
    pub fn refresh_collection(&self) {
        if let Ok(mut view) = self.shared.view.lock()
            && !self.shared.cancelled.load(Ordering::Acquire)
            && !view.suspended()
        {
            view.refresh_requested = true;
            self.shared.control.notify_one();
        }
    }

    /// Signal the writer before joining it. The current SQLite batch may
    /// still be waiting for readers, and must finish or roll back intact.
    pub fn request_stop(&self) {
        self.shared.cancelled.store(true, Ordering::Release);
        if let Some(bridge) = &self.shared.connected {
            bridge.interrupt();
        }
        // Synchronize with both wait predicates so the wake cannot be lost.
        let _guard = self.shared.view.lock();
        self.shared.control.notify_one();
    }

    pub fn stop(&self) {
        self.request_stop();
        if let Ok(mut task) = self.task.lock()
            && let Some(worker) = task.take()
        {
            let _ = worker.join();
        }
        if let Some(bridge) = &self.shared.connected {
            bridge.drain();
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn run_connected(&self, bridge: &Bridge, interval: Duration) -> Result<(), ReadError> {
        let stopping = || self.cancelled.load(Ordering::Acquire);
        loop {
            {
                let view = self.view.lock().map_err(|_| UNAVAILABLE)?;
                let mut view = self
                    .control
                    .wait_while(view, |v| v.suspended() && !stopping())
                    .map_err(|_| UNAVAILABLE)?;
                if stopping() {
                    return Ok(());
                }
                view.interrupted = false;
                view.refresh_requested = false;
            }
            // Never hold the published-view lock while awaiting the owner.
            bridge.poll(&self.cancelled, || {
                self.view
                    .lock()
                    .map_or(true, |v| v.suspended() || v.interrupted)
            })?;
            let view = self.view.lock().map_err(|_| UNAVAILABLE)?;
            drop(
                self.control
                    .wait_timeout_while(view, interval, |v| {
                        !v.interrupted && !v.refresh_requested && !stopping()
                    })
                    .map_err(|_| UNAVAILABLE)?,
            );
        }
    }

    fn check_store(&self) -> Result<(), ReadError> {
        self.home.verify_store()?;
        let info = fs::symlink_metadata(&self.database).map_err(|_| UNAVAILABLE)?;
        if self.file != (info.dev(), info.ino())
            || info.nlink() != 1
            || !info.is_file()
            || info.mode() & 0o077 != 0
            || self.database.canonicalize().map_err(|_| UNAVAILABLE)? != self.database
        {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }

    fn run_beta(
        &self,
        (mut session, mut workflow): (Session, Workflow),
        interval: Duration,
    ) -> Result<(), ReadError> {
        let stopping = || self.cancelled.load(Ordering::Acquire);
        let mut version = 0_u64;
        loop {
            {
                let mut view = self.view.lock().map_err(|_| UNAVAILABLE)?;
                if view.suspended() && !stopping() {
                    workflow.pause().map_err(|_| UNAVAILABLE)?;
                    view = self
                        .control
                        .wait_while(view, |v| v.suspended() && !stopping())
                        .map_err(|_| UNAVAILABLE)?;
                    if !stopping() {
                        workflow.resume().map_err(|_| UNAVAILABLE)?;
                    }
                }
                if stopping() {
                    return Ok(());
                }
                view.refresh_requested = false;
                view.interrupted = false;
            }
            self.check_store()?;
            let prices = session.refresh_prices().map_err(|_| UNAVAILABLE)?;
            let mut updated = None;
            if let Ok(store) = session.ready_store() {
                let before = store
                    .ledger()
                    .map_err(|_| UNAVAILABLE)?
                    .history_stamp()
                    .map_err(|_| UNAVAILABLE)?;
                let scan = workflow.poll(store, &self.cancelled, |file| {
                    beta_input::evidence(&self.home.root, file)
                });
                if stopping() {
                    return Ok(());
                }
                updated = Some(scan.map_err(|_| UNAVAILABLE)?);
                let after = store
                    .ledger()
                    .map_err(|_| UNAVAILABLE)?
                    .history_stamp()
                    .map_err(|_| UNAVAILABLE)?;
                if after != before {
                    version += 1;
                }
            }
            let mut view = self.view.lock().map_err(|_| UNAVAILABLE)?;
            view.status.prices = Some(prices);
            view.status.version = version.to_string();
            if let Some(states) = updated {
                view.status.sources = states;
            } else {
                for state in &mut view.status.sources {
                    state.phase = Phase::Failed;
                    state.problem = Some(Problem::Storage);
                }
            }
            drop(
                self.control
                    .wait_timeout_while(view, interval, |v| {
                        !v.interrupted && !v.refresh_requested && !stopping()
                    })
                    .map_err(|_| UNAVAILABLE)?,
            );
        }
    }

    fn run(&self, db: Ledger, interval: Duration) -> Result<(), ReadError> {
        let (kimi, codex) = self.home.roots();
        let mut collector = Collector::new(&db, kimi, codex);
        let mut version = 0u64;
        let stopping = || self.cancelled.load(Ordering::Acquire);
        loop {
            {
                let view = self.view.lock().map_err(|_| UNAVAILABLE)?;
                let mut view = self
                    .control
                    .wait_while(view, |v| v.suspended() && !stopping())
                    .map_err(|_| UNAVAILABLE)?;
                if stopping() {
                    return Ok(());
                }
                view.refresh_requested = false;
                if std::mem::take(&mut view.interrupted) {
                    collector.reset();
                }
            }
            self.check_store()?;
            let prices = self.home.refresh_prices(&db)?;
            let now = (self.clock)();
            // Clear the published view immediately if already interrupted at the tick.
            // The collector also checks after discovery, before admitting new samples.
            {
                let mut view = self.view.lock().map_err(|_| UNAVAILABLE)?;
                view.status.prices = Some(prices);
                if stopping() || view.interrupted {
                    continue;
                }
                if collector.clock_interrupted(now) {
                    collector.reset();
                    view.live.interrupt();
                    view.recent = RecentSamples::default();
                }
            }
            let mut round =
                collector.poll_with_clock(now, &*self.clock, &self.cancelled, |progress| {
                    if let Ok(mut view) = self.view.lock() {
                        view.status.sources[..progress.len()].clone_from_slice(progress);
                    }
                });
            if self.desktop_samples && !stopping() {
                let (states, changed) =
                    super::antigravity::poll(&self.home.root, &db, now, &self.cancelled);
                round.sources.extend(states);
                round.changed |= changed;
            }
            let recent = collector.recent().snapshot();
            // A synthetic response ID is unique within its source. Reconcile only on the
            // writer: replays can postdate a restart, and a terminal can lack a timestamp.
            let mut candidates = std::collections::BTreeSet::new();
            if round.changed {
                let view = self.view.lock().map_err(|_| UNAVAILABLE)?;
                candidates.extend(view.live.tracked().cloned());
            }
            candidates.extend(round.signals.iter().map(|s| s.key.clone()));
            let mut retired = Vec::new();
            for key in candidates {
                let source = match key.source {
                    Tool::Kimi => "kimi",
                    Tool::Codex => "codex",
                    Tool::Claude | Tool::AntigravityApp | Tool::AntigravityIde => continue,
                };
                if db
                    .get(source, &key.response)
                    .map_err(|_| UNAVAILABLE)?
                    .is_some_and(|e| e.response.as_ref() == Some(&key.response))
                {
                    retired.push(key);
                }
            }
            {
                let mut view = self.view.lock().map_err(|_| UNAVAILABLE)?;
                // A power or manual pause edge invalidates only online evidence.
                if view.interrupted {
                    round
                        .signals
                        .retain(|s| s.kind == crate::monitor::SignalKind::Cancel);
                } else {
                    view.recent = recent;
                }
                round.publish_live(&mut view.live, &retired);
                if round.changed {
                    version += 1;
                    view.status.version = version.to_string();
                }
                view.status.sources = round.sources;
                // Retain a wake requested during discovery or a transaction.
                // Suspended writers wait indefinitely at the top of the loop.
                drop(
                    self.control
                        .wait_timeout_while(view, interval, |v| {
                            !v.interrupted && !v.refresh_requested && !stopping()
                        })
                        .map_err(|_| UNAVAILABLE)?,
                );
            }
        }
    }
}
