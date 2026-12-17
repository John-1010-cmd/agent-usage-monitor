use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use agent_usage_monitor::{
    catalog::{Alias, Catalog, CatalogEntry, Decision, Layer, MatchInfo, MatchedBy, Rule},
    ledger::{Batch, Candidate, Error, Ledger, PricingAudit},
    pricing::{Price, Tokens},
};

const V1_APPLICATION_ID: i32 = 0x4155_4d31;

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work/native");
        fs::create_dir_all(&scratch).unwrap();
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = scratch.join(format!("catalog-versions-{}-{id}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create isolated catalog test directory: {error}"),
            }
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let result = fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            result.unwrap();
        }
    }
}

fn catalog(version: &str, output_rate: &str, multiplier: &str) -> Catalog {
    Catalog {
        version: version.into(),
        entries: vec![CatalogEntry {
            layer: Layer::Builtin,
            source: "codex".into(),
            model: "m".into(),
            rule: Rule::Rates(["0", "0", "0", output_rate].map(String::from)),
        }],
        aliases: Vec::new(),
        multipliers: [("codex".into(), multiplier.into())].into(),
    }
}

fn alias() -> Alias {
    Alias {
        source: "codex".into(),
        raw: "a".into(),
        canonical: "m".into(),
        evidence: "synthetic client mapping".into(),
    }
}

fn book(ledger: &Ledger, from: u64, key: &str, raw_model: &str) {
    ledger
        .commit(Batch {
            source: "codex",
            stream: "log",
            from,
            through: from + 1,
            events: &[Candidate {
                key: key.into(),
                raw_model: Some(raw_model.into()),
                tokens: Tokens {
                    new_input: Some(0),
                    cache_read: Some(0),
                    cache_write: Some(0),
                    output: Some(20),
                    ..Tokens::default()
                },
                ..Candidate::default()
            }],
            states: &[],
        })
        .unwrap();
}

#[test]
fn catalog_activated_before_reopen_prices_a_later_batch_using_its_saved_alias() {
    let dir = TestDir::new();
    let db = dir.path("ledger.db");
    let mut initial = catalog("P1", "10", "1.50");
    initial.aliases.push(alias());
    let ledger = Ledger::open(&db).unwrap();
    ledger.activate_catalog(&initial).unwrap();
    drop(ledger);

    let ledger = Ledger::open(&db).unwrap();
    book(&ledger, 0, "after-reopen", "a");
    drop(ledger);

    let ledger = Ledger::open(&db).unwrap();
    let row = ledger.get("codex", "after-reopen").unwrap().unwrap();
    assert_eq!(row.raw_model.as_deref(), Some("a"));
    assert_eq!(row.charge.unwrap().total, "0.0003");
    assert_eq!(
        row.pricing_audit,
        Some(PricingAudit {
            catalog_version: "P1".into(),
            decision: Decision::Priced {
                price: Price {
                    version: "P1".into(),
                    price_key: "m".into(),
                    rates: ["0", "0", "0", "10"].map(String::from),
                    multiplier: "1.50".into(),
                },
                matched: MatchInfo {
                    layer: Layer::Builtin,
                    raw_model: "a".into(),
                    matched_key: "m".into(),
                    by: MatchedBy::Canonical {
                        evidence: "synthetic client mapping".into(),
                    },
                },
            },
            frozen: true,
        })
    );
}

#[test]
fn conflicting_version_id_does_not_change_pricing_after_reopen() {
    let dir = TestDir::new();
    let db = dir.path("ledger.db");
    let ledger = Ledger::open(&db).unwrap();
    ledger
        .activate_catalog(&catalog("P1", "10", "1.5"))
        .unwrap();
    book(&ledger, 0, "before-conflict", "m");
    let conflict = ledger.activate_catalog(&catalog("P1", "99", "7"));
    drop(ledger);

    let ledger = Ledger::open(&db).unwrap();
    book(&ledger, 1, "after-conflict", "m");
    drop(ledger);

    let ledger = Ledger::open(&db).unwrap();
    for key in ["before-conflict", "after-conflict"] {
        let row = ledger.get("codex", key).unwrap().unwrap();
        assert_eq!(row.charge.unwrap().total, "0.0003");
        assert_eq!(row.pricing_audit.unwrap().catalog_version, "P1");
    }
    assert!(matches!(conflict, Err(Error::Catalog(_))), "{conflict:?}");
}

#[test]
fn reordered_catalog_is_the_same_version_and_can_be_reactivated() {
    let dir = TestDir::new();
    let db = dir.path("ledger.db");
    let mut initial = catalog("P1", "10", "1.5");
    initial.entries.push(CatalogEntry {
        layer: Layer::Manual,
        source: "codex".into(),
        model: "other-model".into(),
        rule: Rule::Rates(["0", "0", "0", "30"].map(String::from)),
    });
    initial.aliases = vec![
        alias(),
        Alias {
            source: "codex".into(),
            raw: "other-alias".into(),
            canonical: "other-model".into(),
            evidence: "different client mapping".into(),
        },
    ];
    let ledger = Ledger::open(&db).unwrap();
    ledger.activate_catalog(&initial).unwrap();
    ledger.activate_catalog(&catalog("P2", "20", "3")).unwrap();
    book(&ledger, 0, "while-P2-was-active", "m");
    drop(ledger);

    initial.entries.reverse();
    initial.aliases.reverse();
    let ledger = Ledger::open(&db).unwrap();
    ledger.activate_catalog(&initial).unwrap();
    book(&ledger, 1, "after-reactivation", "other-alias");
    drop(ledger);

    let ledger = Ledger::open(&db).unwrap();
    let new = ledger.get("codex", "after-reactivation").unwrap().unwrap();
    assert_eq!(new.charge.unwrap().total, "0.0009");
    assert_eq!(new.pricing_audit.unwrap().catalog_version, "P1");
    let history = ledger.get("codex", "while-P2-was-active").unwrap().unwrap();
    assert_eq!(history.charge.unwrap().total, "0.0012");
    assert_eq!(history.pricing_audit.unwrap().catalog_version, "P2");
}

#[test]
fn invalid_successor_leaves_the_persisted_deletion_in_force_after_reopen() {
    let dir = TestDir::new();
    let db = dir.path("ledger.db");
    let mut initial = catalog("P1", "10", "1");
    initial.aliases.push(alias());
    initial.entries.push(CatalogEntry {
        layer: Layer::Manual,
        source: "codex".into(),
        model: "a".into(),
        rule: Rule::Deleted,
    });
    let ledger = Ledger::open(&db).unwrap();
    ledger.activate_catalog(&initial).unwrap();
    let mut invalid = catalog("invalid", "99", "5");
    invalid.aliases.push(alias());
    invalid.entries.push(CatalogEntry {
        layer: Layer::Builtin,
        source: "claude".into(),
        model: "unused".into(),
        rule: Rule::Rates(["-2", "0", "0", "0"].map(String::from)),
    });
    let attempted = ledger.activate_catalog(&invalid);
    drop(ledger);

    let ledger = Ledger::open(&db).unwrap();
    book(&ledger, 0, "still-deleted", "a");
    drop(ledger);

    let ledger = Ledger::open(&db).unwrap();
    let row = ledger.get("codex", "still-deleted").unwrap().unwrap();
    assert_eq!(row.raw_model.as_deref(), Some("a"));
    assert_eq!(row.charge, None);
    assert_eq!(
        row.pricing_audit,
        Some(PricingAudit {
            catalog_version: "P1".into(),
            decision: Decision::Deleted {
                matched: MatchInfo {
                    layer: Layer::Manual,
                    raw_model: "a".into(),
                    matched_key: "a".into(),
                    by: MatchedBy::Raw,
                },
            },
            frozen: false,
        })
    );
    assert!(matches!(attempted, Err(Error::Catalog(_))), "{attempted:?}");
}

#[test]
fn opening_a_new_ledger_installs_empty_v5_codex_replay_tables() {
    let dir = TestDir::new();
    let path = dir.path("new.db");
    drop(Ledger::open(&path).unwrap());

    assert_empty_v5_codex_replay(&path);
}

#[test]
fn a_new_v6_ledger_starts_with_no_sync_successes_and_rejects_invalid_rows() {
    let dir = TestDir::new();
    let path = dir.path("new-v6.db");
    drop(Ledger::open(&path).unwrap());
    assert_empty_v6_sync_success(&path);

    let db = rusqlite::Connection::open(&path).unwrap();
    let reject = |values: &str| {
        let error = db
            .execute_batch(&format!(
                "INSERT INTO sync_source_success (source, last_success_ms) VALUES ({values})"
            ))
            .unwrap_err();
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation),
            "{values}: {error}"
        );
    };
    for values in [
        "'other', 0",
        "NULL, 0",
        "'kimi', NULL",
        "'kimi', -1",
        "'kimi', 0.5",
        "'kimi', 'not an integer'",
    ] {
        reject(values);
    }
    for source in ["kimi", "codex", "claude"] {
        db.execute(
            "INSERT INTO sync_source_success (source, last_success_ms) VALUES (?1, 0)",
            [source],
        )
        .unwrap();
    }
    reject("'kimi', 1");
}

fn assert_empty_v6_sync_success(path: &Path) {
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let version: i32 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 6);
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM sync_source_success", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0, "no success is known for any source");
}

fn assert_empty_v5_codex_replay(path: &Path) {
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut columns = db
        .prepare("SELECT name, type, \"notnull\", pk FROM pragma_table_info(?1) ORDER BY cid")
        .unwrap();
    for (table, expected) in [
        (
            "codex_checkpoints",
            &[
                ("stream", 1),
                ("position", 0),
                ("stamp", 0),
                ("thread", 0),
                ("segment", 0),
            ][..],
        ),
        ("codex_facts", &[("fact_key", 1), ("state", 0)]),
        (
            "codex_gaps",
            &[("stream", 1), ("position", 2), ("reason", 0)],
        ),
        (
            "codex_dependencies",
            &[("prerequisite", 1), ("dependent", 2)],
        ),
    ] {
        let actual: Vec<(String, String, bool, i32)> = columns
            .query_map([table], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let expected: Vec<_> = expected
            .iter()
            .map(|&(name, pk)| (name.to_owned(), "TEXT".to_owned(), name != "segment", pk))
            .collect();
        assert_eq!(actual, expected, "columns of {table}");
        let count: i64 = db
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0, "initial rows in {table}");
    }
}

fn create_v1(path: &Path) -> rusqlite::Connection {
    let mut db = rusqlite::Connection::open(path).unwrap();
    let tx = db.transaction().unwrap();
    tx.execute_batch(include_str!("../migrations/0001_ledger.sql"))
        .unwrap();
    tx.pragma_update(None, "application_id", V1_APPLICATION_ID)
        .unwrap();
    tx.pragma_update(None, "user_version", 1).unwrap();
    tx.commit().unwrap();
    db
}

#[test]
fn explicit_v1_through_v4_upgrades_install_v5_codex_tables_and_empty_v6_sync_success() {
    let dir = TestDir::new();
    for version in 1..=4 {
        let path = dir.path(&format!("v{version}.db"));
        let backup = dir.path(&format!("before-v{version}-upgrade.db"));
        drop(create_legacy(&path, version));

        match version {
            1 => Ledger::upgrade_v1_with_backup(&path, &backup),
            2 => Ledger::upgrade_v2_with_backup(&path, &backup),
            3 => Ledger::upgrade_v3_with_backup(&path, &backup),
            4 => Ledger::upgrade_v4_with_backup(&path, &backup),
            _ => unreachable!(),
        }
        .unwrap();
        assert_empty_v5_codex_replay(&path);
        assert_empty_v6_sync_success(&path);
    }
}

fn create_legacy(path: &Path, version: i32) -> rusqlite::Connection {
    let mut db = create_v1(path);
    let tx = db.transaction().unwrap();
    for (introduced, sql) in [
        (2, include_str!("../migrations/0002_price_catalog.sql")),
        (3, include_str!("../migrations/0003_kimi.sql")),
        (4, include_str!("../migrations/0004_claude_replay.sql")),
        (5, include_str!("../migrations/0005_codex_replay.sql")),
    ] {
        if introduced <= version {
            tx.execute_batch(sql).unwrap();
        }
    }
    tx.pragma_update(None, "user_version", version).unwrap();
    tx.commit().unwrap();
    db
}

#[test]
fn v5_needs_a_successful_explicit_backup_before_upgrading_committed_wal_data() {
    let dir = TestDir::new();
    let path = dir.path("v5.db");
    let wal = dir.path("v5.db-wal");
    let backup = dir.path("before-v5-upgrade.db");
    let mut legacy = create_legacy(&path, 5);
    legacy.pragma_update(None, "journal_mode", "WAL").unwrap();
    legacy.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    let main_before_wal = fs::read(&path).unwrap();
    seed_v1(&mut legacy);
    legacy
        .execute_batch(
            "INSERT INTO codex_checkpoints (stream, position, stamp, thread, segment)
                 VALUES ('log', '12', 'v5-stamp', 'v5-thread', 'v5-segment');
             INSERT INTO codex_gaps (stream, position, reason)
                 VALUES ('log', '6', 'invalid_record');",
        )
        .unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        main_before_wal,
        "fixture must not checkpoint"
    );
    let wal_before = fs::read(&wal).unwrap();
    assert!(wal_before.len() > 32);

    assert!(matches!(
        Ledger::open(&path),
        Err(Error::UnsupportedSchema { found: 5 })
    ));
    assert_eq!(fs::read(&path).unwrap(), main_before_wal);
    assert_eq!(fs::read(&wal).unwrap(), wal_before);

    fs::write(&backup, b"existing backup").unwrap();
    assert!(matches!(
        Ledger::upgrade_v5_with_backup(&path, &backup),
        Err(Error::Catalog(_))
    ));
    assert_eq!(fs::read(&backup).unwrap(), b"existing backup");
    assert_eq!(fs::read(&path).unwrap(), main_before_wal);
    assert_eq!(fs::read(&wal).unwrap(), wal_before);
    fs::remove_file(&backup).unwrap();

    Ledger::upgrade_v5_with_backup(&path, &backup).unwrap();
    drop(legacy);
    assert!(matches!(
        Ledger::open(&backup),
        Err(Error::UnsupportedSchema { found: 5 })
    ));

    let restored = dir.path("restored-v5.db");
    fs::copy(&backup, &restored).unwrap();
    Ledger::upgrade_v5_with_backup(&restored, dir.path("before-restored-v5-upgrade.db")).unwrap();
    for path in [&path, &restored] {
        assert_empty_v6_sync_success(path);
        let ledger = Ledger::open(path).unwrap();
        assert_v1_usage_and_cursors(&ledger);
        assert_eq!(ledger.codex_gap_count("log").unwrap(), 1);
    }
}

#[test]
fn v4_needs_an_explicit_upgrade_with_a_standalone_backup_of_committed_wal() {
    let dir = TestDir::new();
    let path = dir.path("v4.db");
    let wal = dir.path("v4.db-wal");
    let backup = dir.path("before-v4-upgrade.db");
    let mut legacy = create_legacy(&path, 4);
    legacy.pragma_update(None, "journal_mode", "WAL").unwrap();
    legacy.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    let main_before_wal = fs::read(&path).unwrap();
    seed_v1(&mut legacy);
    legacy
        .execute(
            "INSERT INTO claude_links (association, request_id, pending_state) \
             VALUES ('old-link', 'old-request', ?1)",
            [r#"{"stamp":{"stage":"Partial","revision":1}}"#],
        )
        .unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        main_before_wal,
        "fixture must not checkpoint"
    );
    let wal_before = fs::read(&wal).unwrap();
    assert!(wal_before.len() > 32);

    assert!(matches!(
        Ledger::open(&path),
        Err(Error::UnsupportedSchema { found: 4 })
    ));
    assert_eq!(fs::read(&path).unwrap(), main_before_wal);
    assert_eq!(fs::read(&wal).unwrap(), wal_before);

    Ledger::upgrade_v4_with_backup(&path, &backup).unwrap();
    drop(legacy);
    assert_empty_v5_codex_replay(&path);
    assert!(matches!(
        Ledger::open(&backup),
        Err(Error::UnsupportedSchema { found: 4 })
    ));

    let restored = dir.path("restored.db");
    fs::copy(&backup, &restored).unwrap();
    Ledger::upgrade_v4_with_backup(&restored, dir.path("before-restored-upgrade.db")).unwrap();
    for db in [&path, &restored] {
        let ledger = Ledger::open(db).unwrap();
        assert_v1_usage_and_cursors(&ledger);
        assert_eq!(ledger.claude_pending_count().unwrap(), 1);
    }
}

fn seed_v1(db: &mut rusqlite::Connection) {
    let tx = db.transaction().unwrap();
    for source in ["codex", "kimi", "claude"] {
        tx.execute(
            "INSERT INTO usage_events (source, event_key, revision, occurred_at_ms, raw_model, \
             tokens, price, charge, reported_metadata) \
             VALUES (?1, 'old-event', '7', 123, 'm', ?2, ?3, ?4, ?5)",
            rusqlite::params![
                source,
                r#"{"new_input":0,"cache_read":0,"cache_write":0,"output":20,"total_input":null}"#,
                r#"{"version":"direct-v1","price_key":"m","rates":["0","0","0","10"],"multiplier":"1.5"}"#,
                r#"{"components":["0","0","0","0.0003"],"total":"0.0003"}"#,
                r#"{"occurred_at_ms":123,"session":null,"response":null,"raw_model":"m"}"#,
            ],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO ingest_cursors (source, stream, position) VALUES (?1, 'log', '12')",
            [source],
        )
        .unwrap();
    }
    tx.execute_batch(
        "INSERT INTO ingest_source_revisions (source, revision) VALUES ('codex', 5);
         INSERT INTO ingest_baselines (source, baseline_key, cumulative_output)
             VALUES ('codex', 'parent', '100');
         INSERT INTO pending_ingest (source, pending_key, cumulative_output, dependency_key)
             VALUES ('codex', 'child', '120', 'parent');
         UPDATE ledger_meta SET historical_revision = 3 WHERE singleton = 1;",
    )
    .unwrap();
    tx.commit().unwrap();
}

fn assert_v1_usage_and_cursors(ledger: &Ledger) {
    for (seq, source) in [(1, "codex"), (2, "kimi"), (3, "claude")] {
        let row = ledger.get(source, "old-event").unwrap().unwrap();
        assert_eq!(row.raw_model.as_deref(), Some("m"));
        assert_eq!(row.revision, 7);
        assert_eq!(row.first_ingest_seq, seq);
        assert_eq!(row.occurred_at_ms, Some(123));
        assert_eq!(row.tokens.output, Some(20));
        assert_eq!(row.charge.unwrap().total, "0.0003");
        assert_eq!(
            row.price,
            Some(Price {
                version: "direct-v1".into(),
                price_key: "m".into(),
                rates: ["0", "0", "0", "10"].map(String::from),
                multiplier: "1.5".into(),
            })
        );
        assert_eq!(row.pricing_audit, None);
        assert_eq!(ledger.cursor(source, "log").unwrap(), 12);
    }
    assert_eq!(ledger.source_revision("codex").unwrap(), 5);
    assert_eq!(ledger.baseline("codex", "parent").unwrap(), Some(100));
    let pending = ledger.pending("codex", "child").unwrap().unwrap();
    assert_eq!(pending.cumulative_output, 120);
    assert_eq!(pending.dependency_key, "parent");
    assert_eq!(ledger.historical_revision().unwrap(), 3);
}

#[test]
fn explicit_v1_upgrade_backs_up_committed_wal_before_migrating() {
    let dir = TestDir::new();
    let db = dir.path("old.db");
    let backup = dir.path("pre-migration.db");
    let mut legacy = create_v1(&db);
    legacy.pragma_update(None, "journal_mode", "WAL").unwrap();
    legacy.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    let main_before_wal = fs::read(&db).unwrap();
    seed_v1(&mut legacy);
    assert_eq!(
        fs::read(&db).unwrap(),
        main_before_wal,
        "fixture must not checkpoint"
    );
    assert!(fs::metadata(dir.path("old.db-wal")).unwrap().len() > 32);

    assert!(matches!(
        Ledger::open(&db),
        Err(Error::UnsupportedSchema { found: 1 })
    ));
    assert_eq!(fs::read(&db).unwrap(), main_before_wal);
    Ledger::upgrade_v1_with_backup(&db, &backup).unwrap();
    drop(legacy);

    let ledger = Ledger::open(&db).unwrap();
    assert_v1_usage_and_cursors(&ledger);
    book(&ledger, 12, "after-upgrade", "m");
    drop(ledger);
    assert!(
        Ledger::open(&db)
            .unwrap()
            .get("codex", "after-upgrade")
            .unwrap()
            .is_some()
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(matches!(
        Ledger::open(&backup),
        Err(Error::UnsupportedSchema { found: 1 })
    ));
    // The backup is itself a v1 ledger; upgrade the disposable copy to inspect it publicly.
    Ledger::upgrade_v1_with_backup(&backup, dir.path("copy-of-v1-backup.db")).unwrap();
    let restored = Ledger::open(&backup).unwrap();
    assert_v1_usage_and_cursors(&restored);
    assert!(restored.get("codex", "after-upgrade").unwrap().is_none());
}

#[test]
fn unsafe_backup_destinations_leave_v1_and_any_existing_backup_untouched() {
    let dir = TestDir::new();
    let db = dir.path("old.db");
    let mut legacy = create_v1(&db);
    seed_v1(&mut legacy);
    drop(legacy);
    let before = fs::read(&db).unwrap();
    let existing = dir.path("existing.db");
    fs::write(&existing, b"unrelated backup sentinel").unwrap();

    assert!(Ledger::upgrade_v1_with_backup(&db, &existing).is_err());
    assert_eq!(fs::read(&existing).unwrap(), b"unrelated backup sentinel");
    assert_eq!(fs::read(&db).unwrap(), before);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);

    // SQLite needs this filename for the original database's own rollback journal.
    let journal = dir.path("old.db-journal");
    assert!(Ledger::upgrade_v1_with_backup(&db, &journal).is_err());
    assert!(!journal.exists());
    assert_eq!(fs::read(&db).unwrap(), before);
    assert!(matches!(
        Ledger::open(&db),
        Err(Error::UnsupportedSchema { found: 1 })
    ));

    Ledger::upgrade_v1_with_backup(&db, dir.path("safe.db")).unwrap();
    assert_v1_usage_and_cursors(&Ledger::open(&db).unwrap());
}

#[test]
fn a_backup_name_with_leftover_sqlite_sidecars_is_not_a_fresh_destination() {
    let dir = TestDir::new();
    let db = dir.path("old.db");
    let mut v1 = create_v1(&db);
    seed_v1(&mut v1);
    drop(v1);
    let bytes = fs::read(&db).unwrap();
    let backup = dir.path("backup.db");
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = dir.path(&format!("backup.db{suffix}"));
        fs::write(&sidecar, b"preexisting sidecar").unwrap();
        assert!(
            Ledger::upgrade_v1_with_backup(&db, &backup).is_err(),
            "reserved {suffix}"
        );
        assert!(!backup.exists());
        assert_eq!(fs::read(&db).unwrap(), bytes);
        assert_eq!(fs::read(&sidecar).unwrap(), b"preexisting sidecar");
        fs::remove_file(sidecar).unwrap();
    }
    Ledger::upgrade_v1_with_backup(&db, &backup).unwrap();
    assert_v1_usage_and_cursors(&Ledger::open(db).unwrap());
}

#[test]
fn a_v2_ledger_needs_an_explicit_backed_up_upgrade() {
    let dir = TestDir::new();
    let db = dir.path("previous.db");
    let mut previous = create_v1(&db);
    seed_v1(&mut previous);
    previous
        .execute_batch(include_str!("../migrations/0002_price_catalog.sql"))
        .unwrap();
    let stored = catalog("p2", "11", "1");
    previous
        .execute(
            "INSERT INTO price_catalog_versions VALUES (?1, ?2)",
            rusqlite::params![stored.version, serde_json::to_string(&stored).unwrap()],
        )
        .unwrap();
    previous
        .execute("INSERT INTO price_catalog_active VALUES (1, 'p2')", [])
        .unwrap();
    previous.pragma_update(None, "user_version", 2).unwrap();
    drop(previous);
    let before = fs::read(&db).unwrap();
    assert!(matches!(
        Ledger::open(&db),
        Err(Error::UnsupportedSchema { found: 2 })
    ));
    assert_eq!(fs::read(&db).unwrap(), before);
    let blocked = dir.path("occupied.db");
    fs::write(&blocked, b"existing backup").unwrap();
    assert!(Ledger::upgrade_v2_with_backup(&db, &blocked).is_err());
    assert_eq!(fs::read(&db).unwrap(), before);
    assert_eq!(fs::read(&blocked).unwrap(), b"existing backup");

    let backup = dir.path("before-kimi.db");
    Ledger::upgrade_v2_with_backup(&db, &backup).unwrap();
    assert!(matches!(
        Ledger::open(&backup),
        Err(Error::UnsupportedSchema { found: 2 })
    ));
    // Upgrade the disposable backup independently, so both versions can be checked via Ledger.
    Ledger::upgrade_v2_with_backup(&backup, dir.path("second-v2-copy.db")).unwrap();
    for path in [&db, &backup] {
        let ledger = Ledger::open(path).unwrap();
        assert_v1_usage_and_cursors(&ledger);
        assert_eq!(ledger.kimi_deferred_count().unwrap(), 0);
        book(&ledger, 12, "still-priced", "m");
        let row = ledger.get("codex", "still-priced").unwrap().unwrap();
        assert_eq!(row.price.unwrap().version, "p2");
        assert_eq!(row.charge.unwrap().total, "0.00022");
    }
}

#[test]
fn v3_is_not_upgraded_implicitly_for_an_offline_replay() {
    let dir = TestDir::new();
    let path = dir.path("v3.db");
    let mut v3 = create_v1(&path);
    seed_v1(&mut v3);
    v3.execute_batch(include_str!("../migrations/0002_price_catalog.sql"))
        .unwrap();
    v3.execute_batch(include_str!("../migrations/0003_kimi.sql"))
        .unwrap();
    v3.execute("INSERT INTO kimi_quarantine (origin, position, fingerprint, reason) VALUES ('synthetic', '1', x'01', 'missing_or_invalid_binding')", []).unwrap();
    v3.pragma_update(None, "user_version", 3).unwrap();
    drop(v3);
    let before = fs::read(&path).unwrap();
    assert!(matches!(
        Ledger::open(&path),
        Err(Error::UnsupportedSchema { found: 3 })
    ));
    assert_eq!(fs::read(&path).unwrap(), before);
    let backup = dir.path("pre-claude.db");
    Ledger::upgrade_v3_with_backup(&path, &backup).unwrap();
    let ledger = Ledger::open(&path).unwrap();
    assert_v1_usage_and_cursors(&ledger);
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 1);
    assert_eq!(ledger.claude_pending_count().unwrap(), 0);
    assert!(matches!(
        Ledger::open(&backup),
        Err(Error::UnsupportedSchema { found: 3 })
    ));
}

#[test]
fn explicit_upgrade_does_not_touch_foreign_or_future_databases() {
    let dir = TestDir::new();
    for (name, application_id, version) in
        [("foreign", 42, 1), ("future", V1_APPLICATION_ID, i32::MAX)]
    {
        let db = dir.path(name);
        let mut fixture = create_v1(&db);
        seed_v1(&mut fixture);
        fixture
            .pragma_update(None, "application_id", application_id)
            .unwrap();
        fixture
            .pragma_update(None, "user_version", version)
            .unwrap();
        drop(fixture);
        let original = fs::read(&db).unwrap();
        let backup = dir.path(&format!("{name}-backup.db"));

        let rejected = Ledger::upgrade_v1_with_backup(&db, &backup);
        if name == "foreign" {
            assert!(matches!(rejected, Err(Error::ForeignDatabase)));
        } else {
            assert!(
                matches!(rejected, Err(Error::UnsupportedSchema { found }) if found == version)
            );
        }
        assert_eq!(fs::read(&db).unwrap(), original);
        assert!(!backup.exists());
    }
}

#[test]
fn a_failed_migration_does_not_partially_upgrade_or_remove_the_completed_backup() {
    let dir = TestDir::new();
    let db = dir.path("old.db");
    let backup = dir.path("pre-migration.db");
    let mut fixture = create_v1(&db);
    seed_v1(&mut fixture);
    // Fail the ALTER TABLE at the end of 0002, after the catalog tables would be created.
    fixture
        .execute_batch("ALTER TABLE usage_events ADD COLUMN pricing_audit TEXT")
        .unwrap();
    drop(fixture);
    let original = fs::read(&db).unwrap();

    assert!(Ledger::upgrade_v1_with_backup(&db, &backup).is_err());
    assert_eq!(fs::read(&db).unwrap(), original);
    assert!(matches!(
        Ledger::open(&db),
        Err(Error::UnsupportedSchema { found: 1 })
    ));
    assert!(matches!(
        Ledger::open(&backup),
        Err(Error::UnsupportedSchema { found: 1 })
    ));
}
