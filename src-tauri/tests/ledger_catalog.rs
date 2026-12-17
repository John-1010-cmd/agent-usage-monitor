use std::{
    fs,
    io::ErrorKind,
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    catalog::{Alias, Catalog, CatalogEntry, Decision, Layer, MatchInfo, MatchedBy, Rule},
    ledger::{Batch, Candidate, Ledger, PricingAudit, Row},
    pricing::{Price, Tokens},
};

struct TestDb(PathBuf);

impl TestDb {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let dir = root.join(format!(
                "ledger-catalog-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {dir:?}: {error}"),
            }
        }
    }

    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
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

fn candidate(key: &str, raw_model: &str, revision: u64, output: u64) -> Candidate {
    Candidate {
        key: key.into(),
        raw_model: Some(raw_model.into()),
        revision,
        tokens: Tokens {
            new_input: Some(0),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(output),
            total_input: None,
        },
        ..Candidate::default()
    }
}

fn commit(ledger: &Ledger, source: &str, progress: Range<u64>, events: &[Candidate]) {
    ledger
        .commit(Batch {
            source,
            stream: "synthetic",
            from: progress.start,
            through: progress.end,
            events,
            states: &[],
        })
        .unwrap_or_else(|error| panic!("commit {source} {progress:?}: {error}"));
}

fn get(ledger: &Ledger, source: &str, key: &str) -> Row {
    ledger
        .get(source, key)
        .unwrap()
        .unwrap_or_else(|| panic!("missing {source}/{key}"))
}

#[test]
fn a_direct_quote_cannot_follow_a_trusted_correction_to_a_different_model() {
    let file = TestDb::new();
    let offer = Price {
        version: "historical-direct".into(),
        price_key: "independent-direct-key".into(),
        rates: ["0", "0", "0", "10"].map(str::to_owned),
        multiplier: "1.5".into(),
    };
    {
        let ledger = file.open();
        commit(
            &ledger,
            "codex",
            0..1,
            &[Candidate {
                price: Some(offer.clone()),
                ..candidate("direct", "model-a", 1, 20)
            }],
        );
    }
    let ledger = file.open();
    let booked = get(&ledger, "codex", "direct");
    assert_eq!(booked.price.as_ref(), Some(&offer));
    assert_eq!(booked.charge.as_ref().unwrap().total, "0.0003");
    let mut active = output_catalog("later", "20", "3");
    active
        .entries
        .push(entry(Layer::Manual, "codex", "model-b", rates("0", "30")));
    ledger.activate_catalog(&active).unwrap();
    commit(
        &ledger,
        "codex",
        1..2,
        &[candidate("direct", "model-a", 2, 30)],
    );
    let tokens_corrected = get(&ledger, "codex", "direct");
    assert_eq!(tokens_corrected.price.as_ref(), Some(&offer));
    assert_eq!(tokens_corrected.charge.as_ref().unwrap().total, "0.00045");
    commit(
        &ledger,
        "codex",
        2..3,
        &[candidate("direct", "model-b", 3, 40)],
    );
    drop(ledger);

    let ledger = file.open();
    let corrected = get(&ledger, "codex", "direct");
    assert_eq!(corrected.raw_model.as_deref(), Some("model-b"));
    assert_eq!(corrected.first_ingest_seq, booked.first_ingest_seq);
    assert_eq!(corrected.charge, None, "the old rates are for model-a");
    assert_eq!(corrected.price, None);
    assert_eq!(corrected.pricing_audit, None);
    assert!(!ledger.backfill_price("codex", "direct").unwrap());
    commit(
        &ledger,
        "codex",
        3..4,
        &[candidate("direct", "model-b", 4, 50)],
    );
    drop(ledger);

    assert_eq!(get(&file.open(), "codex", "direct").charge, None);
}

fn rates(input: &str, output: &str) -> Rule {
    Rule::Rates([input, "0", "0", output].map(str::to_owned))
}

fn entry(layer: Layer, source: &str, model: &str, rule: Rule) -> CatalogEntry {
    CatalogEntry {
        layer,
        source: source.into(),
        model: model.into(),
        rule,
    }
}

fn alias(source: &str, raw: &str, canonical: &str) -> Alias {
    Alias {
        source: source.into(),
        raw: raw.into(),
        canonical: canonical.into(),
        evidence: "synthetic adapter mapping".into(),
    }
}

#[test]
fn a_manual_raw_lookup_beats_the_public_alias_without_changing_attribution() {
    let file = TestDb::new();
    let catalog = Catalog {
        version: "P1".into(),
        entries: vec![
            entry(Layer::Public, "codex", "model-m", rates("2", "0")),
            entry(Layer::Builtin, "codex", "model-a", rates("1", "0")),
            entry(Layer::Manual, "codex", "model-a", rates("3", "0")),
        ],
        aliases: vec![alias("codex", "model-a", "model-m")],
        ..Catalog::default()
    };
    {
        let ledger = file.open();
        ledger.activate_catalog(&catalog).unwrap();
        let reported = Candidate {
            tokens: Tokens {
                new_input: Some(1_000_000),
                cache_read: Some(0),
                cache_write: Some(0),
                output: Some(0),
                total_input: None,
            },
            ..candidate("response", "model-a", 1, 0)
        };
        commit(&ledger, "codex", 0..1, std::slice::from_ref(&reported));
        commit(&ledger, "kimi", 0..1, &[reported]);
    }

    let ledger = file.open();
    let row = get(&ledger, "codex", "response");
    assert_eq!(row.source, "codex");
    assert_eq!(row.raw_model.as_deref(), Some("model-a"));
    let expected_price = Price {
        version: "P1".into(),
        price_key: "model-a".into(),
        rates: ["3", "0", "0", "0"].map(str::to_owned),
        multiplier: "1".into(),
    };
    let charge = row.charge.unwrap();
    assert_eq!(charge.components, ["3", "0", "0", "0"]);
    assert_eq!(charge.total, "3");
    assert_eq!(row.price.as_ref(), Some(&expected_price));
    assert_eq!(
        row.pricing_audit,
        Some(PricingAudit {
            catalog_version: "P1".into(),
            decision: Decision::Priced {
                price: expected_price,
                matched: MatchInfo {
                    layer: Layer::Manual,
                    raw_model: "model-a".into(),
                    matched_key: "model-a".into(),
                    by: MatchedBy::Raw,
                },
            },
            frozen: true,
        })
    );
    let other = get(&ledger, "kimi", "response");
    assert_eq!(other.source, "kimi");
    assert_eq!(other.raw_model.as_deref(), Some("model-a"));
    assert_eq!(other.charge, None);
    assert_eq!(
        other.pricing_audit,
        Some(PricingAudit {
            catalog_version: "P1".into(),
            decision: Decision::Missing,
            frozen: false,
        })
    );
}

fn output_catalog(version: &str, output: &str, multiplier: &str) -> Catalog {
    Catalog {
        version: version.into(),
        entries: vec![entry(
            Layer::Builtin,
            "codex",
            "model-a",
            rates("0", output),
        )],
        multipliers: [("codex".into(), multiplier.into())].into(),
        ..Catalog::default()
    }
}

#[test]
fn a_token_correction_keeps_the_original_catalog_rates_and_multiplier() {
    let file = TestDb::new();
    {
        let ledger = file.open();
        ledger
            .activate_catalog(&output_catalog("P1", "10", "1.50"))
            .unwrap();
        commit(
            &ledger,
            "codex",
            0..1,
            &[candidate("old", "model-a", 1, 20)],
        );
    }
    let ledger = file.open();
    let booked = get(&ledger, "codex", "old");
    assert_eq!(booked.charge.as_ref().unwrap().total, "0.0003");
    ledger
        .activate_catalog(&output_catalog("P2", "20", "3"))
        .unwrap();
    commit(
        &ledger,
        "codex",
        1..2,
        &[candidate("new", "model-a", 1, 20)],
    );
    drop(ledger);

    let ledger = file.open();
    assert_eq!(get(&ledger, "codex", "old"), booked);
    let new = get(&ledger, "codex", "new");
    assert_eq!(new.charge.as_ref().unwrap().total, "0.0012");
    assert_eq!(new.pricing_audit.unwrap().catalog_version, "P2");
    assert_eq!(ledger.historical_revision().unwrap(), 0);
    let evidence = Candidate {
        raw_model: None,
        ..candidate("old", "model-a", 2, 30)
    };
    commit(&ledger, "codex", 2..2, std::slice::from_ref(&evidence));
    commit(&ledger, "codex", 2..2, &[evidence]);
    drop(ledger);

    let ledger = file.open();
    let corrected = get(&ledger, "codex", "old");
    assert_eq!(corrected.revision, 2);
    assert_eq!(corrected.first_ingest_seq, booked.first_ingest_seq);
    assert_eq!(corrected.raw_model.as_deref(), Some("model-a"));
    let charge = corrected.charge.as_ref().unwrap();
    assert_eq!(charge.components, ["0", "0", "0", "0.00045"]);
    assert_eq!(charge.total, "0.00045");
    assert_eq!(corrected.price, booked.price);
    assert_eq!(corrected.pricing_audit, booked.pricing_audit);
    assert_eq!(ledger.historical_revision().unwrap(), 1);
}

#[test]
fn a_corrected_model_is_looked_up_with_its_original_version_and_alias_evidence() {
    let file = TestDb::new();
    let mut original = output_catalog("P1", "10", "1.5");
    original.entries.push(entry(
        Layer::Public,
        "codex",
        "canonical-b",
        rates("0", "4"),
    ));
    original
        .aliases
        .push(alias("codex", "model-b", "canonical-b"));
    {
        let ledger = file.open();
        ledger.activate_catalog(&original).unwrap();
        commit(
            &ledger,
            "codex",
            0..1,
            &[candidate("old", "model-a", 1, 20)],
        );
    }
    let ledger = file.open();
    let booked = get(&ledger, "codex", "old");
    let mut active = output_catalog("P2", "20", "3");
    active
        .entries
        .push(entry(Layer::Manual, "codex", "model-b", rates("0", "50")));
    ledger.activate_catalog(&active).unwrap();
    commit(
        &ledger,
        "codex",
        1..2,
        &[candidate("old", "model-b", 2, 30)],
    );
    drop(ledger);

    let ledger = file.open();
    let corrected = get(&ledger, "codex", "old");
    assert_eq!(corrected.first_ingest_seq, booked.first_ingest_seq);
    assert_eq!(corrected.raw_model.as_deref(), Some("model-b"));
    assert_eq!(corrected.charge.as_ref().unwrap().total, "0.00018");
    let expected = Price {
        version: "P1".into(),
        price_key: "canonical-b".into(),
        rates: ["0", "0", "0", "4"].map(str::to_owned),
        multiplier: "1.5".into(),
    };
    assert_eq!(corrected.price.as_ref(), Some(&expected));
    assert_eq!(
        corrected.pricing_audit,
        Some(PricingAudit {
            catalog_version: "P1".into(),
            decision: Decision::Priced {
                price: expected,
                matched: MatchInfo {
                    layer: Layer::Public,
                    raw_model: "model-b".into(),
                    matched_key: "canonical-b".into(),
                    by: MatchedBy::Canonical {
                        evidence: "synthetic adapter mapping".into()
                    },
                },
            },
            frozen: true,
        })
    );
}

#[test]
fn first_successful_backfill_freezes_a_real_zero_without_advancing_ingestion() {
    let file = TestDb::new();
    let free = candidate("free-history", "model-a", 1, 20);
    let missing = candidate("missing-history", "unknown", 1, 20);
    let incomplete = Candidate {
        tokens: Tokens {
            cache_read: None,
            ..free.tokens.clone()
        },
        ..candidate("incomplete-history", "model-a", 1, 20)
    };
    {
        let ledger = file.open();
        commit(
            &ledger,
            "codex",
            0..30,
            &[free.clone(), missing, incomplete],
        );
        commit(&ledger, "kimi", 0..12, std::slice::from_ref(&free));
    }
    let ledger = file.open();
    let before = get(&ledger, "codex", "free-history");
    let prior_missing = get(&ledger, "codex", "missing-history");
    let prior_incomplete = get(&ledger, "codex", "incomplete-history");
    let other_source = get(&ledger, "kimi", "free-history");
    let codex_revision = ledger.source_revision("codex").unwrap();
    let kimi_revision = ledger.source_revision("kimi").unwrap();
    assert_eq!(before.charge, None);
    assert_eq!(before.pricing_audit, None);
    ledger
        .activate_catalog(&output_catalog("P2-free", "0", "3"))
        .unwrap();
    commit(&ledger, "codex", 30..30, &[free]);
    assert_eq!(
        get(&ledger, "codex", "free-history"),
        before,
        "a replay is not a backfill"
    );
    assert!(ledger.backfill_price("codex", "free-history").unwrap());
    assert!(!ledger.backfill_price("codex", "free-history").unwrap());
    assert!(!ledger.backfill_price("codex", "missing-history").unwrap());
    assert!(
        !ledger
            .backfill_price("codex", "incomplete-history")
            .unwrap()
    );
    assert!(!ledger.backfill_price("codex", "no-event").unwrap());
    drop(ledger);

    let ledger = file.open();
    let backfilled = get(&ledger, "codex", "free-history");
    assert_eq!(backfilled.first_ingest_seq, before.first_ingest_seq);
    assert_eq!(backfilled.revision, before.revision);
    assert_eq!(backfilled.tokens, before.tokens);
    let charge = backfilled.charge.as_ref().unwrap();
    assert_eq!(charge.components, ["0", "0", "0", "0"]);
    assert_eq!(charge.total, "0");
    assert_eq!(backfilled.price.as_ref().unwrap().multiplier, "3");
    let audit = backfilled.pricing_audit.as_ref().unwrap();
    assert_eq!(audit.catalog_version, "P2-free");
    assert!(audit.frozen);
    assert_eq!(get(&ledger, "codex", "missing-history"), prior_missing);
    assert_eq!(
        get(&ledger, "codex", "incomplete-history"),
        prior_incomplete
    );
    assert_eq!(get(&ledger, "kimi", "free-history"), other_source);
    assert_eq!(ledger.historical_revision().unwrap(), 1);
    assert_eq!(ledger.source_revision("codex").unwrap(), codex_revision + 1);
    assert_eq!(ledger.source_revision("kimi").unwrap(), kimi_revision);
    assert_eq!(ledger.cursor("codex", "synthetic").unwrap(), 30);
    assert_eq!(ledger.cursor("kimi", "synthetic").unwrap(), 12);

    ledger
        .activate_catalog(&output_catalog("P3", "20", "4"))
        .unwrap();
    assert!(!ledger.backfill_price("codex", "free-history").unwrap());
    commit(
        &ledger,
        "codex",
        30..30,
        &[candidate("free-history", "model-a", 2, 40)],
    );
    drop(ledger);
    let corrected = get(&file.open(), "codex", "free-history");
    assert_eq!(corrected.charge, backfilled.charge);
    assert_eq!(corrected.price, backfilled.price);
    assert_eq!(corrected.pricing_audit, backfilled.pricing_audit);
}

#[test]
fn original_deleted_and_missing_models_cannot_be_resurrected_by_todays_prices() {
    let file = TestDb::new();
    let mut original = output_catalog("P1", "10", "1.5");
    original.entries.extend([
        entry(Layer::Manual, "codex", "blocked", Rule::Deleted),
        entry(Layer::Public, "codex", "canonical-b", rates("0", "4")),
    ]);
    original
        .aliases
        .push(alias("codex", "blocked", "canonical-b"));
    {
        let ledger = file.open();
        ledger.activate_catalog(&original).unwrap();
        commit(
            &ledger,
            "codex",
            0..2,
            &[
                candidate("removed", "model-a", 1, 20),
                candidate("absent", "model-a", 1, 20),
            ],
        );
    }
    let ledger = file.open();
    let mut active = output_catalog("P2", "20", "3");
    active.entries.extend([
        entry(Layer::Manual, "codex", "blocked", rates("0", "30")),
        entry(Layer::Manual, "codex", "unknown-in-p1", rates("0", "40")),
    ]);
    ledger.activate_catalog(&active).unwrap();
    let corrections = [
        candidate("removed", "blocked", 2, 30),
        candidate("absent", "unknown-in-p1", 2, 30),
    ];
    commit(&ledger, "codex", 2..3, &corrections);
    drop(ledger);

    let ledger = file.open();
    let removed = get(&ledger, "codex", "removed");
    let absent = get(&ledger, "codex", "absent");
    let deleted = Decision::Deleted {
        matched: MatchInfo {
            layer: Layer::Manual,
            raw_model: "blocked".into(),
            matched_key: "blocked".into(),
            by: MatchedBy::Raw,
        },
    };
    for (row, decision) in [(&removed, deleted), (&absent, Decision::Missing)] {
        assert_eq!(row.price, None);
        assert_eq!(row.charge, None);
        assert_eq!(
            row.pricing_audit,
            Some(PricingAudit {
                catalog_version: "P1".into(),
                decision,
                frozen: true,
            })
        );
        assert!(!ledger.backfill_price("codex", &row.key).unwrap());
    }
    assert_eq!(ledger.historical_revision().unwrap(), 1);
    assert_eq!(get(&ledger, "codex", "removed"), removed);
    assert_eq!(get(&ledger, "codex", "absent"), absent);
    commit(
        &ledger,
        "codex",
        3..3,
        &[
            candidate("removed", "blocked", 3, 50),
            candidate("absent", "unknown-in-p1", 3, 50),
        ],
    );
    drop(ledger);

    let ledger = file.open();
    for before in [removed, absent] {
        let row = get(&ledger, "codex", &before.key);
        assert_eq!(row.charge, None);
        assert_eq!(row.pricing_audit, before.pricing_audit);
        assert_eq!(row.first_ingest_seq, before.first_ingest_seq);
        assert_eq!(row.revision, 3);
    }
}

#[test]
fn an_active_tombstone_blocks_a_direct_offer_but_does_not_freeze_unpriced_history() {
    let file = TestDb::new();
    let mut published = output_catalog("published", "1", "1");
    published.entries.push(entry(
        Layer::Public,
        "codex",
        "canonical-a",
        rates("0", "2"),
    ));
    published
        .aliases
        .push(alias("codex", "model-a", "canonical-a"));
    let mut blocked = published.clone();
    blocked.version = "blocked".into();
    blocked
        .entries
        .push(entry(Layer::Manual, "codex", "model-a", Rule::Deleted));
    {
        let ledger = file.open();
        ledger.activate_catalog(&published).unwrap();
        commit(
            &ledger,
            "codex",
            0..1,
            &[candidate("before-delete", "model-a", 1, 20)],
        );
    }
    {
        let ledger = file.open();
        ledger.activate_catalog(&blocked).unwrap();
        commit(
            &ledger,
            "codex",
            1..2,
            &[Candidate {
                price: Some(Price {
                    version: "direct-offer".into(),
                    price_key: "model-a".into(),
                    rates: ["0", "0", "0", "9"].map(str::to_owned),
                    multiplier: "1".into(),
                }),
                ..candidate("after-delete", "model-a", 1, 20)
            }],
        );
    }

    let ledger = file.open();
    let before = get(&ledger, "codex", "before-delete");
    assert_eq!(before.charge.as_ref().unwrap().total, "0.00004");
    let after = get(&ledger, "codex", "after-delete");
    assert_eq!(after.raw_model.as_deref(), Some("model-a"));
    assert_eq!(after.charge, None);
    assert_eq!(after.price, None);
    assert_eq!(
        after.pricing_audit,
        Some(PricingAudit {
            catalog_version: "blocked".into(),
            decision: Decision::Deleted {
                matched: MatchInfo {
                    layer: Layer::Manual,
                    raw_model: "model-a".into(),
                    matched_key: "model-a".into(),
                    by: MatchedBy::Raw,
                }
            },
            frozen: false,
        })
    );
    assert!(!ledger.backfill_price("codex", "after-delete").unwrap());
    ledger
        .activate_catalog(&output_catalog("replacement", "4", "2"))
        .unwrap();
    assert_eq!(get(&ledger, "codex", "after-delete"), after);
    assert!(ledger.backfill_price("codex", "after-delete").unwrap());
    assert!(!ledger.backfill_price("codex", "before-delete").unwrap());
    drop(ledger);

    let ledger = file.open();
    let filled = get(&ledger, "codex", "after-delete");
    assert_eq!(filled.charge.as_ref().unwrap().total, "0.00016");
    assert_eq!(filled.first_ingest_seq, after.first_ingest_seq);
    let audit = filled.pricing_audit.unwrap();
    assert_eq!(audit.catalog_version, "replacement");
    assert!(audit.frozen);
    assert_eq!(get(&ledger, "codex", "before-delete"), before);
}

#[test]
fn an_estimation_error_rolls_back_the_batch_but_stale_evidence_is_not_priced() {
    use agent_usage_monitor::ledger::{Error, IngestChange};

    let file = TestDb::new();
    {
        let ledger = file.open();
        commit(
            &ledger,
            "codex",
            0..5,
            &[candidate("booked", "model-a", 2, 20)],
        );
    }
    let ledger = file.open();
    let booked = get(&ledger, "codex", "booked");
    let source_revision = ledger.source_revision("codex").unwrap();
    let mut catalog = output_catalog("large-rate", "1", "1");
    catalog.entries.push(entry(
        Layer::Manual,
        "codex",
        "excessive",
        rates("0", "340282366920938463463374607431768211455"),
    ));
    ledger.activate_catalog(&catalog).unwrap();
    let invalid = candidate("invalid", "excessive", 1, 2);
    let changes = [
        IngestChange::ExpectSourceRevision(source_revision),
        IngestChange::SetBaseline {
            key: "pending-baseline".into(),
            cumulative_output: 20,
        },
    ];
    let error = ledger
        .commit(Batch {
            source: "codex",
            stream: "synthetic",
            from: 5,
            through: 10,
            events: &[candidate("uncommitted", "model-a", 1, 1), invalid.clone()],
            states: &changes,
        })
        .unwrap_err();
    assert!(matches!(error, Error::InvalidEvent { key, reason }
        if key == "invalid" && reason.contains("decimal coefficient overflow")));
    drop(ledger);

    let ledger = file.open();
    assert_eq!(ledger.cursor("codex", "synthetic").unwrap(), 5);
    assert_eq!(ledger.baseline("codex", "pending-baseline").unwrap(), None);
    assert_eq!(ledger.source_revision("codex").unwrap(), source_revision);
    assert_eq!(ledger.historical_revision().unwrap(), 0);
    assert!(ledger.get("codex", "uncommitted").unwrap().is_none());
    assert!(ledger.get("codex", "invalid").unwrap().is_none());
    commit(
        &ledger,
        "codex",
        5..5,
        &[Candidate {
            key: "booked".into(),
            ..invalid
        }],
    );
    drop(ledger);

    let ledger = file.open();
    assert_eq!(get(&ledger, "codex", "booked"), booked);
    assert_eq!(ledger.source_revision("codex").unwrap(), source_revision);
    assert_eq!(ledger.historical_revision().unwrap(), 0);
}
