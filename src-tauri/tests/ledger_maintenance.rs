#![cfg(unix)]

use agent_usage_monitor::{
    catalog::Catalog,
    ledger::{
        Batch, Candidate, IngestChange, Ledger,
        maintenance::{Error, backup, inspect},
    },
    local_prices,
    pricing::Tokens,
};
use rusqlite::Connection;
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let name = format!(
                "m3-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create synthetic root: {e}"),
            }
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn ledger_file(&self) -> PathBuf {
        let path = self.path("usage.sqlite3");
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn base() -> Catalog {
    Catalog {
        version: "fixture-base".into(),
        ..Catalog::default()
    }
}

fn activate(root: &Path, ledger: &Ledger, rate: &str) {
    let settings = serde_json::json!({
        "entries": [{"source":"kimi","model":"demo","rates":["0","0","0",rate]}],
        "multipliers": {"kimi":"1.5"}
    });
    local_prices::write_atomic(root, &base(), settings.to_string().as_bytes()).unwrap();
    local_prices::reload(ledger, root, &base()).unwrap();
}

#[test]
fn antigravity_prices_positions_and_success_times_survive_a_v6_snapshot() {
    use agent_usage_monitor::{
        antigravity::{Binding, Input},
        dashboard::{Mode, Request, Source as Filter},
        local_store,
        sync::{SelectedFile, Source, sync_once_with_clock},
    };
    use std::time::{Duration, UNIX_EPOCH};

    let root = Scratch::new();
    let store = local_store::initialize(&root.0).unwrap();
    let db = store.ledger().unwrap();
    let folder = root.path("local-data");
    let catalog = base();
    let settings = serde_json::json!({
        "entries": [
            {"source":"antigravity_app","model":"gemini-example","rates":["0","0","0","10"]},
            {"source":"antigravity_ide","model":"gemini-example","rates":["1","1","1","20"]}
        ],
        "multipliers":{"antigravity_app":"2","antigravity_ide":"3"}
    });
    local_prices::write_atomic(&folder, &catalog, settings.to_string().as_bytes()).unwrap();
    local_prices::reload(db, &folder, &catalog).unwrap();
    let clients = [
        (
            "antigravity_app",
            Source::AntigravityApp,
            Filter::AntigravityApp,
            include_str!("fixtures/antigravity/app.jsonl"),
            2000,
            Some("0.00014"),
        ),
        (
            "antigravity_ide",
            Source::AntigravityIde,
            Filter::AntigravityIde,
            include_str!("fixtures/antigravity/ide.jsonl"),
            3000,
            None,
        ),
    ];
    for (key, source, _, data, at, _) in clients {
        let dir = root.path(key);
        fs::create_dir(&dir).unwrap();
        let file = Path::new("transcript.jsonl");
        fs::write(
            dir.join(file),
            format!("{}\n", data.lines().next().unwrap()),
        )
        .unwrap();
        for ms in [at, 1000] {
            let input = Input {
                root: &dir,
                relative_jsonl: file,
                stream: "s",
                source,
            };
            let mut selection = [SelectedFile::antigravity(input, |_| {
                Some(Binding {
                    conversation_id: "demo-session".into(),
                    response_id: "demo-first".into(),
                })
            })];
            let report = sync_once_with_clock(db, &mut selection, || {
                UNIX_EPOCH + Duration::from_millis(ms)
            });
            let selected = if source == Source::AntigravityApp {
                report.antigravity_app
            } else {
                report.antigravity_ide
            };
            assert_eq!(
                selected.status(),
                agent_usage_monitor::sync::Status::ReadThrough
            );
            assert_eq!(db.last_sync_success_ms(source).unwrap(), Some(at as i64));
        }
    }
    let backup_dir = root.path("backup-antigravity");
    let snapshot = store.backup(&backup_dir, &catalog).unwrap();
    assert_eq!(snapshot.schema, 6);
    let target = root.path("candidate-antigravity");
    assert_eq!(
        inspect(&backup_dir, &catalog)
            .unwrap()
            .restore_into(&target)
            .unwrap(),
        snapshot
    );
    let restored = Ledger::open(target.join("usage.sqlite3")).unwrap();
    for (key, source, filter, _, at, cost) in clients {
        let state = &snapshot.sources[key];
        assert_eq!((state.events, state.cursors, state.baselines), (1, 1, 0));
        assert_eq!(state.estimated, u64::from(cost.is_some()));
        assert_eq!(state.last_success_ms, Some(at as i64));
        assert_eq!(
            restored.last_sync_success_ms(source).unwrap(),
            state.last_success_ms
        );
        assert_eq!(
            restored.cursor(key, "s").unwrap(),
            db.cursor(key, "s").unwrap()
        );
        let page = restored
            .read_dashboard(&Request {
                mode: Mode::Local,
                source: filter,
                page: 1,
                snapshot: None,
            })
            .unwrap();
        assert_eq!(page.summary.known_cost_usd.as_deref(), cost);
    }
}

fn append(db: &Ledger, source: &str, from: u64) {
    db.commit(Batch {
        source,
        stream: "unit",
        from,
        through: from + 1,
        events: &[Candidate {
            key: format!("event-{from}"),
            raw_model: Some("demo".into()),
            tokens: Tokens {
                new_input: Some(0),
                cache_read: Some(0),
                cache_write: Some(0),
                output: Some(20),
                total_input: None,
            },
            ..Candidate::default()
        }],
        states: &[
            IngestChange::ExpectSourceRevision(db.source_revision(source).unwrap()),
            IngestChange::SetBaseline {
                key: "base".into(),
                cumulative_output: 100 + from,
            },
            IngestChange::SetPending {
                key: "waiting".into(),
                cumulative_output: 200 + from,
                dependency_key: "missing".into(),
            },
        ],
    })
    .unwrap();
}

#[test]
fn wal_snapshot_and_price_override_restore_together_without_sources_or_live_cutover() {
    let root = Scratch::new();
    let path = root.ledger_file();
    let writer = Ledger::open(&path).unwrap();
    let wal = Connection::open(&path).unwrap();
    wal.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
        .unwrap();
    activate(&root.0, &writer, "10");
    for source in ["kimi", "codex", "claude"] {
        append(&writer, source, 0);
    }
    assert!(root.path("usage.sqlite3-wal").metadata().unwrap().len() > 32);
    let original = writer.get("kimi", "event-0").unwrap().unwrap();
    assert_eq!(original.charge.as_ref().unwrap().total, "0.0003");
    let store = root.path("backup-one");
    let first = backup(&root.0, &store, &base()).unwrap();
    assert_eq!(first.schema, 6);
    assert!(first.at_ms > 0 && first.override_sha256.is_some());
    assert!(first.active_catalog_sha256.is_some());
    assert_eq!(first.ledger_sha256.len(), 64);
    for source in ["kimi", "codex", "claude"] {
        assert_eq!(first.sources[source].events, 1);
        assert_eq!(first.sources[source].revision, 1);
    }
    assert!(!store.join("usage.sqlite3-wal").exists());
    assert!(!store.join("usage.sqlite3-shm").exists());
    assert!(!store.join("usage.sqlite3-journal").exists());
    assert_eq!(
        wal.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    assert_eq!(store.metadata().unwrap().mode() & 0o077, 0);
    for item in fs::read_dir(&store).unwrap() {
        let meta = item.unwrap().metadata().unwrap();
        assert_eq!((meta.mode() & 0o077, meta.nlink()), (0, 1));
    }
    activate(&root.0, &writer, "20");
    append(&writer, "kimi", 1);
    let target = root.path("candidate-one");
    let prices = base();
    let plan = inspect(&store, &prices).unwrap();
    assert_eq!(plan.report(), &first);
    assert_eq!(plan.restore_into(&target).unwrap(), first);
    let restored = Ledger::open(target.join("usage.sqlite3")).unwrap();
    assert_eq!(restored.get("kimi", "event-0").unwrap().unwrap(), original);
    assert!(restored.get("kimi", "event-1").unwrap().is_none());
    for source in ["kimi", "codex", "claude"] {
        assert_eq!(restored.cursor(source, "unit").unwrap(), 1);
        assert_eq!(restored.baseline(source, "base").unwrap(), Some(100));
        assert_eq!(
            restored
                .pending(source, "waiting")
                .unwrap()
                .unwrap()
                .cumulative_output,
            200
        );
    }
    local_prices::reload(&restored, &target, &prices).unwrap();
    append(&restored, "kimi", 1);
    let amount = |db: &Ledger| {
        db.get("kimi", "event-1")
            .unwrap()
            .unwrap()
            .charge
            .unwrap()
            .total
    };
    assert_eq!(amount(&restored), "0.0003");
    assert_eq!(amount(&writer), "0.0006");
    assert!(
        inspect(&store, &prices)
            .unwrap()
            .restore_into(&target)
            .is_err()
    );
    assert_eq!(amount(&restored), "0.0003");
}

#[test]
fn refuse_stale_or_corrupt_bundle_and_mismatched_effective_prices() {
    let root = Scratch::new();
    let db = Ledger::open(root.ledger_file()).unwrap();
    let prices = base();
    activate(&root.0, &db, "10");
    let store = root.path("backup-one");
    backup(&root.0, &store, &prices).unwrap();
    let preview = inspect(&store, &prices).unwrap();
    let target = root.path("candidate-stale");
    fs::write(store.join("model-pricing.json"), b"{}").unwrap();
    assert!(preview.restore_into(&target).is_err());
    assert!(!target.exists());
    fs::write(root.path("model-pricing.json"), br#"{"entries":[]}"#).unwrap();
    assert_eq!(
        backup(&root.0, &root.path("backup-wrong"), &prices),
        Err(Error::Prices)
    );
    activate(&root.0, &db, "10");
    let bad = root.path("backup-corrupt");
    backup(&root.0, &bad, &prices).unwrap();
    fs::write(bad.join("usage.sqlite3"), b"not sqlite").unwrap();
    assert!(inspect(&bad, &prices).is_err());
    assert!(backup(&root.0, &bad, &prices).is_err());
    assert_eq!(fs::read(bad.join("usage.sqlite3")).unwrap(), b"not sqlite");
}

#[test]
fn foreign_ledger_links_sidecars_and_unsafe_destinations_are_refused() {
    let root = Scratch::new();
    let path = root.ledger_file();
    let prices = base();
    let store = root.path("backup-safe");
    assert!(backup(&root.0, &store, &prices).is_err());
    assert_eq!(path.metadata().unwrap().len(), 0);
    assert!(!store.exists());
    let db = Ledger::open(&path).unwrap();
    let alias = root.path("alias");
    symlink(&root.0, &alias).unwrap();
    assert!(backup(&alias, &store, &prices).is_err());
    assert!(backup(&root.0, &alias.join("backup-linked"), &prices).is_err());
    // On macOS adding/removing a hard link invalidates a live SQLite vnode.
    // Verify the bytes and reopen without CREATE after injecting this fault.
    drop(db);
    let original = fs::read(&path).unwrap();
    fs::hard_link(&path, root.path("second")).unwrap();
    assert!(backup(&root.0, &store, &prices).is_err());
    fs::remove_file(root.path("second")).unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
    let db = Ledger::open_dashboard_readonly(&path).unwrap().unwrap();
    let first = backup(&root.0, &store, &prices).unwrap();
    assert_eq!(first.active_catalog_sha256, None);
    let plan = inspect(&store, &prices).unwrap();
    assert!(plan.restore_into(&root.path("data")).is_err());
    assert!(!root.path("data").exists());
    symlink(&path, store.join("usage.sqlite3-wal")).unwrap();
    assert!(inspect(&store, &prices).is_err());
    assert_eq!(db.source_revision("kimi").unwrap(), 0);
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod rebuild {
    use super::*;
    use agent_usage_monitor::{
        codex,
        discovery::{Candidate as Input, Evidence, Roots, discover},
        ledger::rebuild::{self, RebuildPreview},
    };
    use std::ops::ControlFlow;

    fn evidence(_: &Input) -> Option<Evidence<'static>> {
        Some(Evidence::Codex(Box::new(|_| {
            Some(codex::Binding::Response)
        })))
    }

    fn rollout(key: &str) -> String {
        let mut lines = include_str!("fixtures/ac1-01/rollout.jsonl").split_inclusive('\n');
        let header = lines.next().unwrap();
        let response = lines.nth(1).unwrap().replace("synthetic-response-c", key);
        format!("{header}{response}")
    }

    fn plan<'a>(
        home: &Path,
        backup: &'a Path,
        prices: &'a Catalog,
    ) -> Result<RebuildPreview<'a>, Error> {
        let found = discover(Roots {
            kimi: None,
            codex: Some(home),
        });
        rebuild::preview(inspect(backup, prices)?, &found, evidence, |_, _| {
            ControlFlow::Continue(())
        })
    }

    fn setup(root: &Scratch, prices: &Catalog) -> (PathBuf, PathBuf, Ledger) {
        let input = root.path("sessions/2000/01/02/rollout-live.jsonl");
        fs::create_dir_all(input.parent().unwrap()).unwrap();
        fs::write(&input, rollout("response-a")).unwrap();
        let db = Ledger::open(root.ledger_file()).unwrap();
        append(&db, "claude", 0);
        let found = discover(Roots {
            kimi: None,
            codex: Some(&root.0),
        });
        found.import_groups(64).unwrap()[0]
            .plan(&db, evidence, |_, _| ControlFlow::Continue(()))
            .unwrap()
            .confirm()
            .unwrap();
        let store = root.path("backup-rebuild");
        backup(&root.0, &store, prices).unwrap();
        (input, store, db)
    }

    #[test]
    fn matching_totals_do_not_prove_identity_and_a_changed_selection_expires() {
        let root = Scratch::new();
        let prices = base();
        let (input, store, db) = setup(&root, &prices);
        fs::write(&input, rollout("response-b")).unwrap();
        assert!(matches!(
            plan(&root.0, &store, &prices),
            Err(Error::Conflict)
        ));
        fs::write(&input, rollout("response-a")).unwrap();
        let pending = plan(&root.0, &store, &prices).unwrap();
        fs::write(&input, rollout("response-b")).unwrap();
        let dest = root.path("candidate-stale");
        assert!(pending.build_into(&dest).is_err());
        assert!(!dest.exists());
        assert!(db.get("codex", "response-b").unwrap().is_none());
        assert!(inspect(&store, &prices).is_ok());
    }

    #[test]
    fn proven_response_enrichment_preserves_first_ingest_and_rejects_conflicting_output() {
        let root = Scratch::new();
        let prices = base();
        let (input, store, db) = setup(&root, &prices);
        let old = db.get("codex", "response-a").unwrap().unwrap();
        let enriched = rollout("response-a").replace(
            r#""output_tokens":90"#,
            r#""input_tokens":40,"output_tokens":90"#,
        );
        fs::write(
            &input,
            enriched.replace(r#""output_tokens":90"#, r#""output_tokens":91"#),
        )
        .unwrap();
        assert!(matches!(
            plan(&root.0, &store, &prices),
            Err(Error::Conflict)
        ));
        fs::write(&input, enriched).unwrap();
        let pending = plan(&root.0, &store, &prices).unwrap();
        assert_eq!(pending.difference().corrected, 1);
        let dest = root.path("candidate-enriched");
        pending.build_into(&dest).unwrap();
        let candidate = Ledger::open(dest.join("usage.sqlite3")).unwrap();
        let new = candidate.get("codex", "response-a").unwrap().unwrap();
        assert_eq!(new.first_ingest_seq, old.first_ingest_seq);
        assert_eq!(new.revision, old.revision + 1);
        assert_eq!(new.tokens.total_input, Some(40));
        assert_eq!(new.tokens.output, old.tokens.output);
        assert_eq!(db.get("codex", "response-a").unwrap().unwrap(), old);
    }

    #[test]
    fn changed_price_file_rejects_current_rebuild_before_candidate_creation() {
        use agent_usage_monitor::local_store;
        let root = Scratch::new();
        let store = local_store::initialize(&root.0).unwrap();
        let prices = base();
        let input = root.path("sessions/2000/01/02/rollout-live.jsonl");
        fs::create_dir_all(input.parent().unwrap()).unwrap();
        fs::write(input, rollout("response-a")).unwrap();
        let found = discover(Roots {
            kimi: None,
            codex: Some(&root.0),
        });
        let saved = root.path("backup-prices");
        let pending =
            rebuild::prepare_current(&store, &saved, &prices, &found, evidence, |_, _| {
                ControlFlow::Continue(())
            })
            .unwrap();
        local_prices::write_atomic(&root.path("local-data"), &prices, br#"{"entries":[]}"#)
            .unwrap();
        let dest = root.path("candidate-prices");
        assert_eq!(pending.build_into(&dest), Err(Error::Changed));
        assert!(!dest.exists());
        assert!(
            inspect(&saved, &prices)
                .unwrap()
                .report()
                .override_sha256
                .is_none()
        );
    }

    #[test]
    fn active_store_requires_a_fresh_backup_after_any_intervening_write() {
        use agent_usage_monitor::local_store;
        let root = Scratch::new();
        let store = local_store::initialize(&root.0).unwrap();
        let prices = base();
        let input = root.path("sessions/2000/01/02/rollout-live.jsonl");
        fs::create_dir_all(input.parent().unwrap()).unwrap();
        fs::write(input, rollout("response-a")).unwrap();
        let found = discover(Roots {
            kimi: None,
            codex: Some(&root.0),
        });
        let backup_path = root.path("backup-first");
        let draft =
            rebuild::prepare_current(&store, &backup_path, &prices, &found, evidence, |_, _| {
                ControlFlow::Continue(())
            })
            .unwrap();
        assert_eq!(draft.difference().added, 1);
        append(store.ledger().unwrap(), "kimi", 0);
        let dest = root.path("candidate-current");
        assert_eq!(draft.build_into(&dest), Err(Error::Changed));
        assert!(!dest.exists());
        let next = root.path("backup-second");
        let ready = rebuild::prepare_current(&store, &next, &prices, &found, evidence, |_, _| {
            ControlFlow::Continue(())
        })
        .unwrap();
        let result = ready.build_into(&dest).unwrap();
        assert_eq!(result.sources["kimi"].events, 1);
        assert_eq!(result.sources["codex"].events, 1);
        assert!(
            store
                .ledger()
                .unwrap()
                .get("codex", "response-a")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            inspect(&backup_path, &prices).unwrap().report().sources["kimi"].events,
            0
        );
        let switched = store
            .prepare_activation(&dest, &prices)
            .unwrap()
            .confirm()
            .unwrap();
        assert!(
            switched
                .ledger()
                .unwrap()
                .get("codex", "response-a")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            switched.ledger().unwrap().source_revision("kimi").unwrap(),
            1
        );
        append(switched.ledger().unwrap(), "kimi", 1);
        assert_eq!(
            switched.prepare_activation(&dest, &prices).err(),
            Some(Error::Changed)
        );
        let reopened = local_store::open_existing(&root.0).unwrap();
        assert_eq!(
            reopened.ledger().unwrap().source_revision("kimi").unwrap(),
            2
        );
    }

    #[test]
    fn independently_replayed_candidate_keeps_other_sources_and_replaces_only_codex_state() {
        let root = Scratch::new();
        let prices = base();
        let (input, store, db) = setup(&root, &prices);
        let old = db.get("codex", "response-a").unwrap().unwrap();
        let archive = root.path("archived_sessions/rollout-copy.jsonl");
        fs::create_dir_all(archive.parent().unwrap()).unwrap();
        fs::rename(input, &archive).unwrap();
        let active = root.path("sessions/2000/01/02/rollout-new.jsonl");
        fs::write(active, rollout("response-b")).unwrap();
        let pending = plan(&root.0, &store, &prices).unwrap();
        let diff = pending.difference();
        assert_eq!((diff.matched, diff.added, diff.corrected), (1, 1, 0));
        let dest = root.path("candidate-rebuilt");
        let output = pending.build_into(&dest).unwrap();
        assert_eq!(
            output.rebuilt_from_sha256.as_ref(),
            Some(&inspect(&store, &prices).unwrap().report().ledger_sha256)
        );
        assert_eq!(output.sources["codex"].events, 2);
        assert_eq!(output.sources["codex"].cursors, 2);
        assert_eq!(
            output.sources["codex"].revision,
            db.source_revision("codex").unwrap() + 1
        );
        assert_eq!(
            output.historical_revision,
            db.historical_revision().unwrap() + 1
        );
        assert_eq!(inspect(&dest, &prices).unwrap().report(), &output);
        let candidate = Ledger::open(dest.join("usage.sqlite3")).unwrap();
        assert_eq!(candidate.get("codex", "response-a").unwrap().unwrap(), old);
        assert!(candidate.get("codex", "response-b").unwrap().is_some());
        assert_eq!(
            candidate.get("claude", "event-0").unwrap(),
            db.get("claude", "event-0").unwrap()
        );
        assert!(db.get("codex", "response-b").unwrap().is_none());
        assert_eq!(
            inspect(&store, &prices).unwrap().report().sources["codex"].events,
            1
        );
    }
}
