use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    catalog::{Alias, Catalog, CatalogEntry, Decision, Layer, MatchInfo, MatchedBy, Rule},
    ledger::{Batch, Candidate, Ledger, PricingAudit, Row},
    pricing::{Charge, Price, Tokens},
};

struct TestDb(PathBuf);

impl TestDb {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let dir = root.join(format!(
                "catalog-lookup-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {dir:?}: {error}"),
            }
        }
    }

    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).expect("open the synthetic lookup ledger")
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            if std::thread::panicking() {
                eprintln!("remove {:?}: {error}", self.0);
            } else {
                panic!("remove {:?}: {error}", self.0);
            }
        }
    }
}

const EVIDENCE: &str = "adapter binding";

fn rates(layer: Layer, source: &str, model: &str, input_rate: &str) -> CatalogEntry {
    CatalogEntry {
        layer,
        source: source.into(),
        model: model.into(),
        rule: Rule::Rates([input_rate, "0", "0", "0"].map(String::from)),
    }
}

fn alias(source: &str, raw: &str, canonical: &str) -> Alias {
    Alias {
        source: source.into(),
        raw: raw.into(),
        canonical: canonical.into(),
        evidence: EVIDENCE.into(),
    }
}

fn event(key: &str, model: &str) -> Candidate {
    Candidate {
        key: key.into(),
        revision: 1,
        raw_model: Some(model.into()),
        tokens: Tokens {
            new_input: Some(1_000_000),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(0),
            ..Tokens::default()
        },
        ..Candidate::default()
    }
}

fn submit(ledger: &Ledger, source: &str, events: &[Candidate]) {
    ledger
        .commit(Batch {
            source,
            stream: "synthetic",
            from: 0,
            through: events.len() as u64,
            events,
            states: &[],
        })
        .unwrap();
}

fn read(ledger: &Ledger, source: &str, key: &str) -> Row {
    ledger
        .get(source, key)
        .unwrap()
        .unwrap_or_else(|| panic!("missing {source}/{key}"))
}

fn quote(version: &str, key: &str, input_rate: &str, multiplier: &str) -> Price {
    Price {
        version: version.into(),
        price_key: key.into(),
        rates: [input_rate, "0", "0", "0"].map(String::from),
        multiplier: multiplier.into(),
    }
}

fn matched(layer: Layer, raw: &str, key: &str, by: MatchedBy) -> MatchInfo {
    MatchInfo {
        layer,
        raw_model: raw.into(),
        matched_key: key.into(),
        by,
    }
}

fn proven() -> MatchedBy {
    MatchedBy::Canonical {
        evidence: EVIDENCE.into(),
    }
}

fn assert_priced(row: Row, price: Price, matched: MatchInfo, total: &str) {
    assert_eq!(row.raw_model.as_deref(), Some(matched.raw_model.as_str()));
    assert_eq!(row.price.as_ref(), Some(&price));
    assert_eq!(
        row.pricing_audit,
        Some(PricingAudit {
            catalog_version: price.version.clone(),
            decision: Decision::Priced { price, matched },
            frozen: true,
        }),
    );
    assert_eq!(
        row.charge,
        Some(Charge {
            components: [total, "0", "0", "0"].map(String::from),
            total: total.into(),
        }),
    );
}

fn assert_unpriced(row: Row, version: &str, decision: Decision) {
    assert_eq!(row.price, None);
    assert_eq!(row.charge, None);
    assert_eq!(
        row.pricing_audit,
        Some(PricingAudit {
            catalog_version: version.into(),
            decision,
            frozen: false,
        }),
    );
}

#[test]
fn raw_name_beats_its_proven_alias_in_the_same_layer() {
    let catalog = Catalog {
        version: "P1".into(),
        entries: vec![
            rates(Layer::Manual, "kimi", "m", "4"),
            rates(Layer::Public, "kimi", "m", "2"),
            rates(Layer::Manual, "kimi", "a", "3"),
        ],
        aliases: vec![alias("kimi", "a", "m")],
        ..Catalog::default()
    };
    let db = TestDb::new();
    {
        let ledger = db.open();
        ledger.activate_catalog(&catalog).unwrap();
        submit(&ledger, "kimi", &[event("raw", "a")]);
    }

    assert_priced(
        read(&db.open(), "kimi", "raw"),
        quote("P1", "a", "3", "1"),
        matched(Layer::Manual, "a", "a", MatchedBy::Raw),
        "3",
    );
}

#[test]
fn higher_layer_proven_alias_beats_lower_layer_raw_name() {
    let catalog = Catalog {
        version: "P2".into(),
        entries: vec![
            rates(Layer::Builtin, "kimi", "a", "1"),
            rates(Layer::Public, "kimi", "a", "2"),
            rates(Layer::Manual, "kimi", "m", "3"),
        ],
        aliases: vec![alias("kimi", "a", "m")],
        ..Catalog::default()
    };
    let db = TestDb::new();
    {
        let ledger = db.open();
        ledger.activate_catalog(&catalog).unwrap();
        submit(&ledger, "kimi", &[event("aliased", "a")]);
    }

    let row = read(&db.open(), "kimi", "aliased");
    assert_eq!(row.source, "kimi");
    assert_priced(
        row,
        quote("P2", "m", "3", "1"),
        matched(Layer::Manual, "a", "m", proven()),
        "3",
    );
}

#[test]
fn tombstone_stops_fallback_but_explicit_zero_is_estimated() {
    let catalog = Catalog {
        version: "P3".into(),
        entries: vec![
            rates(Layer::Public, "kimi", "m", "2"),
            rates(Layer::Builtin, "kimi", "free", "5"),
            rates(Layer::Public, "kimi", "free", "0"),
            CatalogEntry {
                layer: Layer::Manual,
                source: "kimi".into(),
                model: "a".into(),
                rule: Rule::Deleted,
            },
        ],
        aliases: vec![alias("kimi", "a", "m")],
        ..Catalog::default()
    };
    let db = TestDb::new();
    {
        let ledger = db.open();
        ledger.activate_catalog(&catalog).unwrap();
        submit(
            &ledger,
            "kimi",
            &[event("deleted", "a"), event("free", "free")],
        );
    }

    let ledger = db.open();
    assert_unpriced(
        read(&ledger, "kimi", "deleted"),
        "P3",
        Decision::Deleted {
            matched: matched(Layer::Manual, "a", "a", MatchedBy::Raw),
        },
    );
    assert_priced(
        read(&ledger, "kimi", "free"),
        quote("P3", "free", "0", "1"),
        matched(Layer::Public, "free", "free", MatchedBy::Raw),
        "0",
    );
}

#[test]
fn sources_are_isolated_and_keep_their_own_multiplier() {
    let catalog = Catalog {
        version: "P4".into(),
        entries: vec![
            rates(Layer::Manual, "codex", "m", "9"),
            rates(Layer::Manual, "kimi", "m", "3"),
            rates(Layer::Builtin, "kimi", "only-kimi", "5"),
        ],
        aliases: vec![alias("kimi", "a", "m")],
        multipliers: [("kimi".into(), "1.50".into())].into(),
    };
    let db = TestDb::new();
    {
        let ledger = db.open();
        ledger.activate_catalog(&catalog).unwrap();
        submit(&ledger, "kimi", &[event("shared", "a")]);
        submit(
            &ledger,
            "codex",
            &[
                event("shared", "a"),
                event("other-source-name", "only-kimi"),
                event("local-name", "m"),
            ],
        );
    }

    let ledger = db.open();
    assert_priced(
        read(&ledger, "kimi", "shared"),
        quote("P4", "m", "3", "1.50"),
        matched(Layer::Manual, "a", "m", proven()),
        "4.5",
    );
    for key in ["shared", "other-source-name"] {
        assert_unpriced(read(&ledger, "codex", key), "P4", Decision::Missing);
    }
    assert_priced(
        read(&ledger, "codex", "local-name"),
        quote("P4", "m", "9", "1"),
        matched(Layer::Manual, "m", "m", MatchedBy::Raw),
        "9",
    );
}

fn assert_rejected_without_replacing_active(bad_catalogs: &[Catalog]) {
    let db = TestDb::new();
    {
        let ledger = db.open();
        ledger
            .activate_catalog(&Catalog {
                version: "stable".into(),
                entries: vec![rates(Layer::Builtin, "kimi", "priced", "2")],
                ..Catalog::default()
            })
            .unwrap();
        for bad in bad_catalogs {
            assert!(
                ledger.activate_catalog(bad).is_err(),
                "invalid catalog accepted: {bad:?}",
            );
        }
    }
    {
        let ledger = db.open();
        submit(&ledger, "kimi", &[event("still-priced", "priced")]);
    }

    assert_priced(
        read(&db.open(), "kimi", "still-priced"),
        quote("stable", "priced", "2", "1"),
        matched(Layer::Builtin, "priced", "priced", MatchedBy::Raw),
        "2",
    );
}

#[test]
fn nonblank_identifiers_and_alias_evidence_are_required() {
    assert_rejected_without_replacing_active(&[
        Catalog {
            version: " \t".into(),
            ..Catalog::default()
        },
        Catalog {
            version: "empty-source".into(),
            entries: vec![rates(Layer::Builtin, "", "model", "1")],
            ..Catalog::default()
        },
        Catalog {
            version: "blank-model".into(),
            entries: vec![rates(Layer::Builtin, "kimi", " ", "1")],
            ..Catalog::default()
        },
        Catalog {
            version: "blank-alias".into(),
            aliases: vec![alias("kimi", "", "m")],
            ..Catalog::default()
        },
        Catalog {
            version: "blank-canonical".into(),
            aliases: vec![alias("kimi", "a", " ")],
            ..Catalog::default()
        },
        Catalog {
            version: "blank-alias-source".into(),
            aliases: vec![alias(" ", "a", "m")],
            ..Catalog::default()
        },
        Catalog {
            version: "unproven-alias".into(),
            aliases: vec![Alias {
                evidence: " \t".into(),
                ..alias("kimi", "a", "m")
            }],
            ..Catalog::default()
        },
        Catalog {
            version: "blank-multiplier-source".into(),
            multipliers: [("".into(), "1".into())].into(),
            ..Catalog::default()
        },
    ]);
}

#[test]
fn duplicate_rules_and_ambiguous_aliases_are_rejected() {
    let duplicate_rule = rates(Layer::Public, "kimi", "unmatched", "4");
    let duplicate_alias = alias("kimi", "a", "m");
    assert_rejected_without_replacing_active(&[
        Catalog {
            version: "duplicate-rule".into(),
            entries: vec![
                duplicate_rule.clone(),
                rates(Layer::Manual, "kimi", "other", "1"),
                duplicate_rule,
            ],
            ..Catalog::default()
        },
        Catalog {
            version: "duplicate-alias".into(),
            aliases: vec![duplicate_alias.clone(), duplicate_alias],
            ..Catalog::default()
        },
        Catalog {
            version: "conflicting-alias".into(),
            aliases: vec![alias("kimi", "a", "m"), alias("kimi", "a", "n")],
            ..Catalog::default()
        },
    ]);
}

#[test]
fn rejects_invalid_decimals_even_when_no_usage_would_match() {
    assert_rejected_without_replacing_active(&[
        Catalog {
            version: "bad-unused-rate".into(),
            entries: vec![CatalogEntry {
                layer: Layer::Builtin,
                source: "codex".into(),
                model: "unused".into(),
                rule: Rule::Rates(["1", "0", "0", "-0.1"].map(String::from)),
            }],
            ..Catalog::default()
        },
        Catalog {
            version: "bad-unused-multiplier".into(),
            multipliers: [("codex".into(), "1e2".into())].into(),
            ..Catalog::default()
        },
    ]);
}

#[test]
fn aliases_are_one_hop_and_unrecognized_names_are_not_guessed() {
    let catalog = Catalog {
        version: "one-hop".into(),
        entries: vec![rates(Layer::Builtin, "kimi", "registered-model", "2")],
        aliases: vec![
            alias("kimi", "m", "registered-model"),
            alias("kimi", "a", "m"),
        ],
        ..Catalog::default()
    };
    let db = TestDb::new();
    {
        let ledger = db.open();
        ledger.activate_catalog(&catalog).unwrap();
        let unknown_model = Candidate {
            raw_model: None,
            ..event("absent", "ignored")
        };
        submit(
            &ledger,
            "kimi",
            &[
                event("chain", "a"),
                event("direct-hop", "m"),
                event("not-exact", "registered-model-2026"),
                unknown_model,
            ],
        );
    }

    let ledger = db.open();
    for key in ["chain", "not-exact", "absent"] {
        assert_unpriced(read(&ledger, "kimi", key), "one-hop", Decision::Missing);
    }
    assert_priced(
        read(&ledger, "kimi", "direct-hop"),
        quote("one-hop", "registered-model", "2", "1"),
        matched(Layer::Builtin, "m", "registered-model", proven()),
        "2",
    );
}
