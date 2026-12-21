#![cfg(unix)]

use agent_usage_monitor::{
    ledger::{Batch, IngestChange},
    local_store::{Error, initialize, open_existing},
};
use rusqlite::Connection;
use std::{
    fs::{self, DirBuilder, Permissions},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "local-store-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("isolated store: {error}"),
            }
        }
    }

    fn data(&self) -> PathBuf {
        self.0.join("local-data")
    }

    fn db(&self) -> PathBuf {
        self.data().join("usage.sqlite3")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn only_explicit_initialization_creates_a_private_store_and_reopen_preserves_state() {
    let root = Scratch::new();
    assert_eq!(open_existing(&root.0).err(), Some(Error::Missing));
    assert!(!root.data().exists());
    fs::write(root.0.join("usage.sqlite3"), b"unrelated").unwrap();
    let store = initialize(&root.0).unwrap();
    assert_eq!(root.data().metadata().unwrap().mode() & 0o777, 0o700);
    assert_eq!(root.db().metadata().unwrap().mode() & 0o777, 0o600);
    store
        .ledger()
        .unwrap()
        .commit(Batch {
            source: "codex",
            stream: "synthetic",
            from: 0,
            through: 7,
            events: &[],
            states: &[IngestChange::ExpectSourceRevision(0)],
        })
        .unwrap();
    assert!(open_existing(&root.0).is_err());
    drop(store);
    assert_eq!(initialize(&root.0).err(), Some(Error::AlreadyExists));
    let opened = open_existing(&root.0).unwrap();
    assert_eq!(
        opened
            .ledger()
            .unwrap()
            .cursor("codex", "synthetic")
            .unwrap(),
        7
    );
    assert_eq!(
        fs::read(root.0.join("usage.sqlite3")).unwrap(),
        b"unrelated"
    );
}

#[test]
fn roots_must_be_absolute_private_and_link_free_even_above_the_fixed_directory() {
    let root = Scratch::new();
    let victim = Scratch::new();
    let alias = root.0.join("alias");
    symlink(&victim.0, &alias).unwrap();
    for invalid in [
        Path::new("invalid").to_owned(),
        victim.0.join("missing"),
        root.0.join("alias/.."),
        alias,
    ] {
        assert!(initialize(&invalid).is_err());
        assert!(open_existing(&invalid).is_err());
    }
    assert!(!victim.0.join("missing").exists());
    fs::set_permissions(&root.0, Permissions::from_mode(0o750)).unwrap();
    assert!(initialize(&root.0).is_err());
    fs::set_permissions(&root.0, Permissions::from_mode(0o700)).unwrap();
    symlink(&victim.0, root.data()).unwrap();
    assert!(initialize(&root.0).is_err());
    assert!(open_existing(&root.0).is_err());
    assert_eq!(fs::read_dir(&victim.0).unwrap().count(), 0);
}

#[test]
fn missing_empty_foreign_or_incompatible_databases_are_not_rewritten() {
    let root = Scratch::new();
    drop(initialize(&root.0).unwrap());
    fs::remove_file(root.db()).unwrap();
    assert_eq!(open_existing(&root.0).err(), Some(Error::Missing));
    assert!(initialize(&root.0).is_err());
    assert!(!root.db().exists());
    for body in [&b""[..], b"not a database"] {
        fs::write(root.db(), body).unwrap();
        fs::set_permissions(root.db(), Permissions::from_mode(0o600)).unwrap();
        assert!(open_existing(&root.0).is_err());
        assert_eq!(fs::read(root.db()).unwrap(), body);
    }
    for sql in [
        "PRAGMA application_id=42",
        "PRAGMA user_version=999",
        "DROP TABLE sync_source_success",
        "PRAGMA journal_mode=WAL",
    ] {
        let other = Scratch::new();
        drop(initialize(&other.0).unwrap());
        Connection::open(other.db())
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        let original = fs::read(other.db()).unwrap();
        assert!(open_existing(&other.0).is_err());
        assert_eq!(fs::read(other.db()).unwrap(), original);
        assert_eq!(fs::read_dir(other.data()).unwrap().count(), 1);
    }
}

#[test]
fn reject_unsafe_database_prices_and_journals_without_following_or_repairing_them() {
    let root = Scratch::new();
    drop(initialize(&root.0).unwrap());
    let file = root.db();
    let preserved = fs::read(&file).unwrap();
    for (path, bad, original) in [(root.data(), 0o755, 0o700), (file.clone(), 0o644, 0o600)] {
        fs::set_permissions(&path, Permissions::from_mode(bad)).unwrap();
        assert!(open_existing(&root.0).is_err());
        fs::set_permissions(path, Permissions::from_mode(original)).unwrap();
    }
    let saved = root.0.join("saved");
    fs::rename(&file, &saved).unwrap();
    symlink(&saved, &file).unwrap();
    assert!(open_existing(&root.0).is_err());
    fs::remove_file(&file).unwrap();
    fs::hard_link(&saved, &file).unwrap();
    assert!(open_existing(&root.0).is_err());
    fs::remove_file(&saved).unwrap();
    for name in [
        "model-pricing.json",
        "usage.sqlite3-wal",
        "usage.sqlite3-shm",
        "usage.sqlite3-journal",
    ] {
        let other = root.data().join(name);
        symlink(&file, &other).unwrap();
        assert!(open_existing(&root.0).is_err());
        fs::remove_file(&other).unwrap();
    }
    assert_eq!(fs::read(file).unwrap(), preserved);
    assert!(open_existing(&root.0).is_ok());
}

#[test]
fn replacing_the_selected_database_invalidates_an_open_handle() {
    let root = Scratch::new();
    let store = initialize(&root.0).unwrap();
    let previous = root.0.join("previous");
    fs::rename(root.db(), &previous).unwrap();
    fs::copy(&previous, root.db()).unwrap();
    assert_eq!(store.ledger().err(), Some(Error::Changed));
}

mod activation {
    use super::*;
    use agent_usage_monitor::{
        catalog::Catalog,
        ledger::{Ledger, maintenance},
        local_store::Store,
    };

    fn advance(db: &Ledger, from: u64) {
        db.commit(Batch {
            source: "kimi",
            stream: "s",
            from,
            through: from + 1,
            events: &[],
            states: &[],
        })
        .unwrap();
    }

    fn fixture() -> (Scratch, Catalog, Store, PathBuf) {
        let dir = Scratch::new();
        let store = initialize(&dir.0).unwrap();
        let base = Catalog {
            version: "base".into(),
            ..Catalog::default()
        };
        let t0 = dir.0.join("backup-t0");
        let candidate = dir.0.join("candidate-t0");
        advance(store.ledger().unwrap(), 0);
        store.backup(&t0, &base).unwrap();
        maintenance::inspect(&t0, &base)
            .unwrap()
            .restore_into(&candidate)
            .unwrap();
        advance(store.ledger().unwrap(), 1);
        (dir, base, store, candidate)
    }

    fn position(store: &Store) -> u64 {
        store.ledger().unwrap().cursor("kimi", "s").unwrap()
    }

    #[test]
    fn initial_generation_is_stable_across_reopen_but_not_shared_by_other_private_roots() {
        let a = Scratch::new();
        let b = Scratch::new();
        let first = initialize(&a.0).unwrap();
        let second = initialize(&b.0).unwrap();
        let generation = first.generation().to_owned();
        assert_ne!(generation, second.generation());
        assert_eq!(first.data_directory().unwrap(), a.data());
        assert_eq!(second.data_directory().unwrap(), b.data());
        assert!(first.rollback_backup().is_none());
        let batch = || Batch {
            source: "kimi",
            stream: "s",
            from: 0,
            through: 1,
            events: &[],
            states: &[],
        };
        assert_eq!(second.commit(&generation, batch()), Err(Error::Changed));
        assert_eq!(position(&second), 0);
        drop(first);
        let reopened = open_existing(&a.0).unwrap();
        assert_eq!(reopened.generation(), generation);
        reopened.commit(&generation, batch()).unwrap();
        assert_eq!(position(&reopened), 1);
    }

    #[test]
    fn switching_and_rollback_preserve_old_files_and_reject_old_batches() {
        let (dir, base, store, path) = fixture();
        let previous = store.generation().to_owned();
        let plan = store.prepare_activation(&path, &base).unwrap();
        assert_eq!(plan.candidate().sources["kimi"].revision, 1);
        assert_eq!(plan.current().sources["kimi"].revision, 2);
        let switched = plan.confirm().unwrap();
        assert_eq!(position(&switched), 1);
        assert_ne!(switched.generation(), previous);
        assert!(switched.rollback_backup().unwrap().is_dir());
        assert_eq!(
            Ledger::open(dir.db()).unwrap().cursor("kimi", "s").unwrap(),
            2
        );
        assert!(
            switched
                .commit(
                    &previous,
                    Batch {
                        source: "kimi",
                        stream: "s",
                        from: 1,
                        through: 2,
                        events: &[],
                        states: &[]
                    }
                )
                .is_err()
        );
        let generation = switched.generation().to_owned();
        let folder = switched.data_directory().unwrap();
        drop(switched);
        let reopened = open_existing(&dir.0).unwrap();
        assert_eq!(reopened.generation(), generation);
        assert_eq!(position(&reopened), 1);
        let restored = reopened.prepare_rollback(&base).unwrap().confirm().unwrap();
        assert_ne!(restored.generation(), generation);
        assert_eq!(position(&restored), 2);
        assert!(folder.is_dir());
        assert_eq!(
            restored
                .prepare_rollback(&base)
                .unwrap()
                .confirm()
                .map(|s| position(&s)),
            Ok(1)
        );
    }

    #[test]
    fn candidate_change_or_concurrent_write_cannot_replace_the_reviewed_store() {
        let (root, base, store, path) = fixture();
        let plan = store.prepare_activation(&path, &base).unwrap();
        advance(&Ledger::open(root.db()).unwrap(), 2);
        assert!(plan.confirm().is_err());
        let reopened = open_existing(&root.0).unwrap();
        assert_eq!(position(&reopened), 3);
        let plan = reopened.prepare_activation(&path, &base).unwrap();
        fs::write(path.join("manifest.json"), b"broken").unwrap();
        assert!(plan.confirm().is_err());
        assert_eq!(position(&open_existing(&root.0).unwrap()), 3);
    }

    #[test]
    fn incomplete_staging_is_ignored_but_a_damaged_or_missing_committed_pointer_is_fatal() {
        let (root, base, store, path) = fixture();
        let plan = store.prepare_activation(&path, &base).unwrap();
        drop(plan);
        fs::write(root.0.join(".active-store-interrupted"), b"{").unwrap();
        let old = open_existing(&root.0).unwrap();
        assert_eq!(position(&old), 2);
        let new = old
            .prepare_activation(&path, &base)
            .unwrap()
            .confirm()
            .unwrap();
        let marker = root.0.join("active-store.json");
        fs::write(&marker, b"bad").unwrap();
        assert!(new.ledger().is_err());
        drop(new);
        assert!(open_existing(&root.0).is_err());
        fs::remove_file(&marker).unwrap();
        assert!(open_existing(&root.0).is_err());
        assert!(initialize(&root.0).is_err());
    }

    #[test]
    fn replacing_a_sealed_rollback_with_a_different_valid_bundle_is_rejected() {
        let (root, base, store, path) = fixture();
        let switched = store
            .prepare_activation(&path, &base)
            .unwrap()
            .confirm()
            .unwrap();
        let backup = switched.rollback_backup().unwrap();
        fs::rename(&backup, root.0.join("preserved")).unwrap();
        fs::rename(&path, &backup).unwrap();
        assert!(maintenance::inspect(&backup, &base).is_ok());
        assert_eq!(switched.prepare_rollback(&base).err(), Some(Error::Changed));
        assert_eq!(position(&open_existing(&root.0).unwrap()), 1);
    }

    #[test]
    fn switching_preserves_the_selected_prices_and_checks_for_edits_during_review() {
        use agent_usage_monitor::local_prices;
        let (root, base, store, path) = fixture();
        let original =
            br#"{"entries":[{"source":"kimi","model":"demo","rates":["0","0","0","8"]}]}"#;
        local_prices::write_atomic(&root.data(), &base, original).unwrap();
        local_prices::reload(store.ledger().unwrap(), &root.data(), &base).unwrap();
        let plan = store.prepare_activation(&path, &base).unwrap();
        let prices = root.data().join("model-pricing.json");
        let saved = fs::read(&prices).unwrap();
        fs::write(&prices, b"{}").unwrap();
        assert_eq!(plan.confirm().err(), Some(Error::Changed));
        fs::write(&prices, &saved).unwrap();
        let store = open_existing(&root.0).unwrap();
        let switched = store
            .prepare_activation(&path, &base)
            .unwrap()
            .confirm()
            .unwrap();
        assert!(
            !switched
                .data_directory()
                .unwrap()
                .join("model-pricing.json")
                .exists()
        );
        let rollback = switched.prepare_rollback(&base).unwrap().confirm().unwrap();
        assert_eq!(
            fs::read(
                rollback
                    .data_directory()
                    .unwrap()
                    .join("model-pricing.json")
            )
            .unwrap(),
            saved
        );
    }

    #[test]
    fn historical_native_schemas_migrate_only_in_an_independent_candidate() {
        use std::os::unix::fs::OpenOptionsExt;
        let migrations = [
            include_str!("../migrations/0001_ledger.sql"),
            include_str!("../migrations/0002_price_catalog.sql"),
            include_str!("../migrations/0003_kimi.sql"),
            include_str!("../migrations/0004_claude_replay.sql"),
            include_str!("../migrations/0005_codex_replay.sql"),
        ];
        for n in 1..=5 {
            let root = Scratch::new();
            let path = root.0.join("usage.sqlite3");
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .unwrap();
            let conn = Connection::open(&path).unwrap();
            for migration in &migrations[..n] {
                conn.execute_batch(migration).unwrap();
            }
            conn.pragma_update(None, "application_id", 0x4155_4d31_i32)
                .unwrap();
            conn.pragma_update(None, "user_version", n as i32).unwrap();
            conn.execute_batch("INSERT INTO ingest_cursors VALUES ('kimi','s','123')")
                .unwrap();
            drop(conn);
            let bytes = fs::read(&path).unwrap();
            let candidate = root.0.join("candidate-migrated");
            let base = Catalog {
                version: "base".into(),
                ..Catalog::default()
            };
            let report = maintenance::migrate_into(&root.0, &candidate, &base).unwrap();
            assert_eq!(report.schema, 6);
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(
                maintenance::inspect(&candidate, &base).unwrap().report(),
                &report
            );
            let db = Ledger::open(candidate.join("usage.sqlite3")).unwrap();
            assert_eq!(db.cursor("kimi", "s").unwrap(), 123);
        }
    }
}
