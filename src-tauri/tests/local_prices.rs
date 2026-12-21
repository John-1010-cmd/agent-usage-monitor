#![cfg(unix)]
use agent_usage_monitor::{
    catalog::{Catalog, CatalogEntry, Layer, Rule},
    ledger::{Batch, Candidate, Ledger},
    local_prices::{Load, reload},
    pricing::Tokens,
};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "prices-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("test.sqlite3")).unwrap()
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn base() -> Catalog {
    Catalog {
        version: "base-v1".into(),
        entries: vec![CatalogEntry {
            layer: Layer::Builtin,
            source: "kimi".into(),
            model: "alpha".into(),
            rule: Rule::Rates(["0", "0", "0", "10"].map(String::from)),
        }],
        ..Catalog::default()
    }
}

fn book(
    db: &Ledger,
    source: &str,
    key: &str,
    model: &str,
    output: u64,
) -> (Option<String>, String) {
    let from = db.cursor(source, "test").unwrap();
    db.commit(Batch {
        source,
        stream: "test",
        from,
        through: from + 1,
        states: &[],
        events: &[Candidate {
            key: key.into(),
            revision: from + 1,
            raw_model: Some(model.into()),
            tokens: Tokens {
                new_input: Some(1_000_000),
                cache_read: Some(0),
                cache_write: Some(0),
                output: Some(output),
                total_input: None,
            },
            ..Candidate::default()
        }],
    })
    .unwrap();
    let event = db.get(source, key).unwrap().unwrap();
    (
        event.charge.map(|c| c.total),
        event.pricing_audit.unwrap().catalog_version,
    )
}

#[test]
fn unchanged_prices_do_not_contend_for_the_next_writer_slot() {
    let home = Home::new();
    let db = home.open();
    assert_eq!(reload(&db, &home.0, &base()), Ok(Load::Builtin));
    let writer = rusqlite::Connection::open(home.0.join("test.sqlite3")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let stable = reload(&db, &home.0, &base());
    writer.execute_batch("ROLLBACK").unwrap();
    assert_eq!(stable, Ok(Load::Builtin));
    let mut conflict = base();
    conflict.entries[0].rule = Rule::Rates(["0", "0", "0", "11"].map(String::from));
    assert!(reload(&db, &home.0, &conflict).is_err());
    assert_eq!(
        book(&db, "kimi", "same-price", "alpha", 20),
        (Some("0.0002".into()), "base-v1".into())
    );
}

#[test]
fn absent_file_activates_the_existing_base_version() {
    let home = Home::new();
    let db = home.open();
    assert_eq!(reload(&db, &home.0, &base()), Ok(Load::Builtin));
    assert_eq!(
        book(&db, "kimi", "first", "alpha", 20),
        (Some("0.0002".into()), "base-v1".into())
    );
}

const NAME: &str = "model-pricing.json";
const P1: &str = r#"{"entries":[{"source":"kimi","model":"alpha","rates":["0","0","0","10"]}],"multipliers":{"kimi":"1.5"}}"#;
const P2: &str = r#"{"entries":[{"source":"kimi","model":"alpha","rates":["0","0","0","20"]}],"multipliers":{"kimi":"3"}}"#;

#[test]
fn unusable_rate_and_multiplier_pairs_cannot_supersede_a_valid_version() {
    use agent_usage_monitor::local_prices::{Error, write_atomic};

    let home = Home::new();
    let db = home.open();
    let path = home.0.join(NAME);
    write_atomic(&home.0, &base(), P1.as_bytes()).unwrap();
    reload(&db, &home.0, &base()).unwrap();
    let before = book(&db, "kimi", "first", "alpha", 20);
    // The decimal strings are individually valid. The first pair overflows even
    // for one output token, the second exceeds 38 places after division by 1M.
    let too_large = P2.replace("\"20\"", &format!("\"{}\"", u128::MAX));
    let too_precise = P2.replace("\"20\"", &format!("\"0.{}1\"", "0".repeat(32)));
    for bytes in [too_large, too_precise] {
        assert_eq!(
            write_atomic(&home.0, &base(), bytes.as_bytes()),
            Err(Error::Invalid)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), P1);
        fs::write(&path, bytes).unwrap();
        assert_eq!(reload(&db, &home.0, &base()), Err(Error::Invalid));
        fs::write(&path, P1).unwrap();
    }
    drop(db);
    assert_eq!(book(&home.open(), "kimi", "last-good", "alpha", 20), before);
}

#[test]
fn effective_rules_and_first_successful_local_backfill_survive_reload_and_deletion() {
    use agent_usage_monitor::local_prices::write_atomic;

    let home = Home::new();
    let db = home.open();
    let activate = |db: &Ledger, json: &str| {
        write_atomic(&home.0, &base(), json.as_bytes()).unwrap();
        assert_eq!(reload(db, &home.0, &base()), Ok(Load::Override));
    };
    // The deleted model must not validate or revive its masked builtin rate.
    let removed = format!(
        r#"{{"entries":[{{"source":"kimi","model":"alpha","delete":true}}],"multipliers":{{"kimi":"{}"}}}}"#,
        u128::MAX
    );
    activate(&db, &removed);
    assert_eq!(book(&db, "kimi", "pending", "alpha", 20).0, None);
    assert!(!db.backfill_price("kimi", "pending").unwrap());
    activate(&db, &P2.replace("\"3\"", "\"3.00\""));
    let cursor = db.cursor("kimi", "test").unwrap();
    assert!(db.backfill_price("kimi", "pending").unwrap());
    assert_eq!(db.cursor("kimi", "test").unwrap(), cursor);
    let event = db.get("kimi", "pending").unwrap().unwrap();
    assert_eq!(event.charge.unwrap().total, "0.0012");
    assert_eq!(event.price.unwrap().multiplier, "3.00");
    let audit = event.pricing_audit.unwrap();
    assert!(audit.frozen);
    drop(db);

    let db = home.open();
    activate(&db, &removed);
    assert!(!db.backfill_price("kimi", "pending").unwrap());
    assert_eq!(
        book(&db, "kimi", "pending", "alpha", 30),
        (Some("0.0018".into()), audit.catalog_version)
    );
    assert_eq!(book(&db, "kimi", "new", "alpha", 30).0, None);
    // An explicit zero multiplier remains an actual free event.
    activate(
        &db,
        &P2.replace("\"3\"", "\"0\"")
            .replace("\"20\"", &format!("\"{}\"", u128::MAX)),
    );
    assert_eq!(
        book(&db, "kimi", "free", "alpha", 20).0.as_deref(),
        Some("0")
    );
}

#[test]
fn ac3_01_changed_rates_and_multiplier_freeze_per_event() {
    let home = Home::new();
    let db = home.open();
    let path = home.0.join(NAME);
    fs::write(&path, P1).unwrap();
    assert_eq!(reload(&db, &home.0, &base()), Ok(Load::Override));
    let (price, version) = book(&db, "kimi", "old", "alpha", 20);
    assert_eq!(price.as_deref(), Some("0.0003"));
    assert_ne!(version, "base-v1");
    fs::write(&path, P2).unwrap();
    assert_eq!(reload(&db, &home.0, &base()), Ok(Load::Override));
    let (price, v2) = book(&db, "kimi", "new", "alpha", 20);
    assert_eq!(price.as_deref(), Some("0.0012"));
    assert_ne!(version, v2);
    assert_eq!(
        book(&db, "kimi", "old", "alpha", 30),
        (Some("0.00045".into()), version)
    );
    fs::write(&path, format!(" {P2}\n")).unwrap();
    reload(&db, &home.0, &base()).unwrap();
    assert_eq!(book(&db, "kimi", "same", "alpha", 20).1, v2);
    fs::remove_file(path).unwrap();
    assert_eq!(reload(&db, &home.0, &base()), Ok(Load::Builtin));
    assert_eq!(book(&db, "kimi", "fallback", "alpha", 20).1, "base-v1");
}

#[test]
fn ac3_02_manual_beats_public_alias_and_deletion_survives_corruption_and_restart() {
    let home = Home::new();
    let path = home.0.join(NAME);
    let db = home.open();
    let mut catalog = base();
    catalog.entries.push(CatalogEntry {
        layer: Layer::Public,
        source: "codex".into(),
        model: "m".into(),
        rule: Rule::Rates(["2", "0", "0", "0"].map(String::from)),
    });
    catalog.aliases.push(agent_usage_monitor::catalog::Alias {
        source: "codex".into(),
        raw: "a".into(),
        canonical: "m".into(),
        evidence: "synthetic".into(),
    });
    fs::write(&path,r#"{"entries":[{"source":"codex","model":"a","rates":["3","0","0","0"]},{"source":"claude","model":"free","rates":["0","0","0","0"]}]}"#).unwrap();
    assert_eq!(reload(&db, &home.0, &catalog), Ok(Load::Override));
    assert_eq!(book(&db, "codex", "manual", "a", 0).0.as_deref(), Some("3"));
    assert_eq!(
        book(&db, "claude", "free", "free", 0).0.as_deref(),
        Some("0")
    );
    assert_eq!(
        book(&db, "kimi", "builtin", "alpha", 20).0.as_deref(),
        Some("0.0002")
    );
    fs::write(
        &path,
        r#"{"entries":[{"source":"codex","model":"a","delete":true}]}"#,
    )
    .unwrap();
    assert_eq!(reload(&db, &home.0, &catalog), Ok(Load::Override));
    let (charge, version) = book(&db, "codex", "gone", "a", 0);
    assert_eq!(charge, None);
    drop(db);
    fs::write(&path, "{").unwrap();
    let db = home.open();
    assert!(reload(&db, &home.0, &catalog).is_err());
    assert_eq!(book(&db, "codex", "later", "a", 0), (None, version));
    assert_eq!(book(&db, "codex", "public", "m", 0).0.as_deref(), Some("2"));
}

#[test]
fn malformed_and_ambiguous_documents_never_activate() {
    use agent_usage_monitor::local_prices::Error;
    let home = Home::new();
    let db = home.open();
    let path = home.0.join(NAME);
    fs::write(&path, P1).unwrap();
    reload(&db, &home.0, &base()).unwrap();
    let invalid=[
        P2.replace("\"entries\"", "\"unexpected\":1,\"entries\""),
        P2.replace("\"entries\"", "\"entries\":[],\"entries\""),
        P2.replace("\"source\"", "\"layer\":\"Manual\",\"source\""),
        P2.replace("\"source\"", "\"source\":\"codex\",\"source\""),
        P2.replace("\"rates\"", "\"delete\":null,\"rates\""),
        P2.replace("\"rates\"", "\"delete\":true,\"rates\""),
        P2.replace("\"20\"", "\"-1\""),P2.replace("\"20\"","20"),
        P2.replace("\"3\"", "\"-0.1\""),P2.replace("\"3\"","\"3\",\"kimi\":\"1\""),
        P2.replace("\"3\"", "\"3\",\"other\":\"1\""),P2.replace("\"3\"", "null"),
        P2.replace("kimi","other"), P2.replace("alpha","  "), P2.replace("alpha","a\\nb"),
        r#"{"entries":[{"source":"kimi","model":"alpha","delete":true},{"source":"kimi","model":"alpha","delete":true}]}"#.into(),
        r#"{"entries":[["kimi","alpha",["0","0","0","1"]]]}"#.into(),
        "{}".into(),"[[]]".into(),"{".into(),format!("{P2} {{}}"),
    ];
    for (index, text) in invalid.iter().enumerate() {
        fs::write(&path, text).unwrap();
        assert_eq!(
            reload(&db, &home.0, &base()),
            Err(Error::Invalid),
            "bad document {index}"
        );
    }
    assert_eq!(
        book(&db, "kimi", "last-good", "alpha", 20).0.as_deref(),
        Some("0.0003")
    );
}

#[test]
fn only_a_bounded_regular_file_beneath_a_private_directory_is_eligible() {
    use agent_usage_monitor::local_prices::Error;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let home = Home::new();
    let db = home.open();
    let dir = home.0.join("data");
    let file = dir.join(NAME);
    let other = home.0.join("other");
    fs::write(&other, P2).unwrap();
    assert!(reload(&db, &dir, &base()).is_err());
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    fs::write(&file, P1).unwrap();
    reload(&db, &dir, &base()).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(reload(&db, &dir, &base()), Err(Error::Unsafe));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let alias = home.0.join("link");
    symlink(&home.0, &alias).unwrap();
    assert!(reload(&db, &alias.join("data"), &base()).is_err());
    fs::remove_file(&file).unwrap();
    symlink(&other, &file).unwrap();
    assert!(reload(&db, &dir, &base()).is_err());
    fs::remove_file(&file).unwrap();
    fs::hard_link(&other, &file).unwrap();
    assert_eq!(reload(&db, &dir, &base()), Err(Error::Unsafe));
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(reload(&db, &dir, &base()).is_err());
    fs::remove_dir(&file).unwrap();
    fs::write(&file, format!("{P2}{}", " ".repeat(1024 * 1024))).unwrap();
    assert_eq!(reload(&db, &dir, &base()), Err(Error::TooLarge));
    assert_eq!(
        book(&db, "kimi", "last-good", "alpha", 20).0.as_deref(),
        Some("0.0003")
    );
}

#[test]
fn atomic_write_publishes_a_private_new_inode_and_preserves_the_previous_file_on_failure() {
    use agent_usage_monitor::local_prices::{Error, write_atomic};
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    };
    let home = Home::new();
    let path = home.0.join(NAME);
    let db = home.open();
    let save = |s: &str| write_atomic(&home.0, &base(), s.as_bytes());
    assert_eq!(save(P1), Ok(()));
    let mut old = fs::File::open(&path).unwrap();
    let before = old.metadata().unwrap();
    assert_eq!(before.mode() & 0o777, 0o600);
    assert_eq!(save("{bad"), Err(Error::Invalid));
    assert_eq!(save(&" ".repeat(1024 * 1024 + 1)), Err(Error::TooLarge));
    assert_eq!(fs::read_to_string(&path).unwrap(), P1);
    fs::set_permissions(&home.0, fs::Permissions::from_mode(0o500)).unwrap();
    let failed = save(P2);
    fs::set_permissions(&home.0, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), P1);
    assert_eq!(save(P2), Ok(()));
    assert_ne!(fs::metadata(&path).unwrap().ino(), before.ino());
    let mut held = String::new();
    old.read_to_string(&mut held).unwrap();
    assert_eq!(held, P1);
    assert_eq!(reload(&db, &home.0, &base()), Ok(Load::Override));
    assert_eq!(
        book(&db, "kimi", "atomic", "alpha", 20).0.as_deref(),
        Some("0.0012")
    );
    let target = home.0.join("other");
    fs::rename(&path, &target).unwrap();
    symlink(&target, &path).unwrap();
    assert!(save(P1).is_err());
    assert!(path.is_symlink());
    fs::remove_file(&path).unwrap();
    fs::hard_link(&target, &path).unwrap();
    assert!(save(P1).is_err());
    assert_eq!(fs::metadata(&target).unwrap().nlink(), 2);
    assert_eq!(fs::read_to_string(target).unwrap(), P2);
}
