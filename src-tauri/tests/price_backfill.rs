use std::sync::atomic::{AtomicBool, Ordering};

use agent_usage_monitor::{
    catalog::{Catalog, CatalogEntry, Layer, Rule},
    ledger::{
        Batch, Candidate, Ledger,
        backfill::{MAX_PAGE_SIZE, start},
    },
    pricing::Tokens,
    sync::{Failure, Source},
};

fn catalog(version: &str, rate: &str) -> Catalog {
    Catalog {
        version: version.into(),
        entries: [("paid", rate), ("free", "0")]
            .into_iter()
            .map(|(model, output)| CatalogEntry {
                layer: Layer::Manual,
                source: "codex".into(),
                model: model.into(),
                rule: Rule::Rates(["0", "0", "0", output].map(String::from)),
            })
            .collect(),
        multipliers: [("codex".into(), "1.5".into())].into(),
        ..Catalog::default()
    }
}

fn event(key: &str, model: &str) -> Candidate {
    Candidate {
        key: key.into(),
        revision: 1,
        raw_model: Some(model.into()),
        tokens: Tokens {
            new_input: Some(0),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(20),
            total_input: None,
        },
        ..Candidate::default()
    }
}

fn book(db: &Ledger, source: &str, events: &[Candidate]) {
    let from = db.cursor(source, "fixture").unwrap();
    db.commit(Batch {
        source,
        stream: "fixture",
        from,
        through: from + 1,
        events,
        states: &[],
    })
    .unwrap();
}

#[test]
fn preview_and_cancel_preserve_history_and_confirm_advances_one_page_at_a_time() {
    let db = Ledger::open(":memory:").unwrap();
    let cancel = AtomicBool::new(false);
    let mut partial = event("partial", "paid");
    partial.tokens.cache_read = None;
    book(&db, "codex", &[event("z", "paid"), event("a", "free")]);
    book(&db, "kimi", &[event("z", "paid")]);
    book(&db, "codex", &[partial, event("missing", "unknown")]);
    db.activate_catalog(&catalog("p1", "10")).unwrap();
    let before = db.get("codex", "z").unwrap().unwrap();
    let source_revision = db.source_revision("codex").unwrap();
    let mut pass = start(&db, Source::Codex, 2).unwrap();
    assert_eq!(pass.catalog_version(), Some("p1"));
    let summary = pass.preview(&cancel).unwrap().unwrap().summary().clone();
    assert_eq!(
        (summary.reviewed, summary.fillable, summary.zero_cost),
        (2, 2, 1)
    );
    assert_eq!(summary.amount_usd.as_deref(), Some("0.0003"));
    assert_eq!(pass.through(), 0);
    let page = pass.preview(&cancel).unwrap().unwrap();
    cancel.store(true, Ordering::Release);
    assert_eq!(page.confirm(&cancel), Err(Failure::Cancelled));
    assert_eq!(pass.preview(&cancel).err(), Some(Failure::Cancelled));
    assert_eq!(db.get("codex", "z").unwrap().unwrap(), before);
    assert_eq!(db.historical_revision().unwrap(), 0);
    assert_eq!(pass.through(), 0);
    cancel.store(false, Ordering::Release);
    let first = pass
        .preview(&cancel)
        .unwrap()
        .unwrap()
        .confirm(&cancel)
        .unwrap();
    assert_eq!(first, summary);
    assert_eq!(pass.through(), first.through);
    assert!(pass.through() < pass.horizon());
    let paid = db.get("codex", "z").unwrap().unwrap();
    assert_eq!(paid.first_ingest_seq, before.first_ingest_seq);
    assert_eq!(paid.charge.unwrap().total, "0.0003");
    assert!(paid.pricing_audit.unwrap().frozen);
    assert_eq!(
        db.get("codex", "a").unwrap().unwrap().charge.unwrap().total,
        "0"
    );
    let last = pass
        .preview(&cancel)
        .unwrap()
        .unwrap()
        .confirm(&cancel)
        .unwrap();
    assert_eq!((last.reviewed, last.unresolved, last.fillable), (2, 2, 0));
    assert_eq!(last.amount_usd, None);
    assert_eq!(pass.through(), pass.horizon());
    assert!(pass.preview(&cancel).unwrap().is_none());
    assert_eq!(db.historical_revision().unwrap(), 1);
    assert_eq!(db.source_revision("codex").unwrap(), source_revision + 1);
    assert_eq!(db.cursor("codex", "fixture").unwrap(), 2);
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), None);
    assert!(db.get("kimi", "z").unwrap().unwrap().charge.is_none());
}

#[test]
fn repricing_skips_frozen_history_even_after_a_correction_loses_its_estimate() {
    let db = Ledger::open(":memory:").unwrap();
    let cancel = AtomicBool::new(false);
    book(&db, "codex", &[event("a", "paid"), event("b", "paid")]);
    db.activate_catalog(&catalog("p1", "10")).unwrap();
    let mut first = start(&db, Source::Codex, 1).unwrap();
    first
        .preview(&cancel)
        .unwrap()
        .unwrap()
        .confirm(&cancel)
        .unwrap();
    let mut correction = event("a", "unlisted");
    correction.revision = 2;
    book(&db, "codex", &[correction]);
    let displaced = db.get("codex", "a").unwrap().unwrap();
    assert!(displaced.charge.is_none());
    assert!(displaced.pricing_audit.as_ref().unwrap().frozen);
    let mut next = catalog("p2", "20");
    next.entries.push(CatalogEntry {
        model: "unlisted".into(),
        ..next.entries[0].clone()
    });
    db.activate_catalog(&next).unwrap();
    assert_eq!(first.preview(&cancel).err(), Some(Failure::Conflict));
    let mut retry = start(&db, Source::Codex, 2).unwrap();
    let page = retry
        .preview(&cancel)
        .unwrap()
        .unwrap()
        .confirm(&cancel)
        .unwrap();
    assert_eq!((page.frozen, page.fillable), (1, 1));
    assert_eq!(page.amount_usd.as_deref(), Some("0.0006"));
    assert_eq!(db.get("codex", "a").unwrap().unwrap(), displaced);
    let mut restored = event("a", "paid");
    restored.revision = 3;
    restored.tokens.output = Some(30);
    book(&db, "codex", &[restored]);
    let old = db.get("codex", "a").unwrap().unwrap();
    assert_eq!(old.charge.as_ref().unwrap().total, "0.00045");
    assert_eq!(old.pricing_audit.as_ref().unwrap().catalog_version, "p1");
    let revision = db.historical_revision().unwrap();
    let mut again = start(&db, Source::Codex, 2).unwrap();
    let done = again
        .preview(&cancel)
        .unwrap()
        .unwrap()
        .confirm(&cancel)
        .unwrap();
    assert_eq!((done.frozen, done.fillable), (2, 0));
    assert_eq!(db.historical_revision().unwrap(), revision);
    assert_eq!(db.get("codex", "a").unwrap().unwrap(), old);
}

#[test]
fn stale_catalog_even_if_reverted_and_intervening_writes_invalidate_confirmation() {
    let db = Ledger::open(":memory:").unwrap();
    let cancel = AtomicBool::new(false);
    book(&db, "codex", &[event("a", "paid")]);
    let original = catalog("p1", "10");
    db.activate_catalog(&original).unwrap();
    let mut pass = start(&db, Source::Codex, 1).unwrap();
    let page = pass.preview(&cancel).unwrap().unwrap();
    db.activate_catalog(&catalog("p2", "20")).unwrap();
    db.activate_catalog(&original).unwrap();
    assert_eq!(page.confirm(&cancel), Err(Failure::Conflict));
    let mut fresh = start(&db, Source::Codex, 1).unwrap();
    let page = fresh.preview(&cancel).unwrap().unwrap();
    book(&db, "kimi", &[event("other", "paid")]);
    assert_eq!(page.confirm(&cancel), Err(Failure::Conflict));
    assert!(db.get("codex", "a").unwrap().unwrap().charge.is_none());
    assert_eq!(db.historical_revision().unwrap(), 0);
}

#[test]
fn bounded_pages_distinguish_no_catalog_and_explicit_zero() {
    let db = Ledger::open(":memory:").unwrap();
    let cancel = AtomicBool::new(false);
    for size in [0, MAX_PAGE_SIZE + 1, usize::MAX] {
        assert_eq!(
            start(&db, Source::Codex, size).err(),
            Some(Failure::PreviewLimit)
        );
    }
    let mut empty = start(&db, Source::Codex, MAX_PAGE_SIZE).unwrap();
    assert!(empty.preview(&cancel).unwrap().is_none());
    book(&db, "codex", &[event("free", "free")]);
    let mut missing = start(&db, Source::Codex, 1).unwrap();
    let page = missing
        .preview(&cancel)
        .unwrap()
        .unwrap()
        .confirm(&cancel)
        .unwrap();
    assert_eq!((page.unresolved, page.amount_usd), (1, None));
    db.activate_catalog(&catalog("p1", "10")).unwrap();
    let mut priced = start(&db, Source::Codex, 1).unwrap();
    let page = priced
        .preview(&cancel)
        .unwrap()
        .unwrap()
        .confirm(&cancel)
        .unwrap();
    assert_eq!((page.zero_cost, page.amount_usd.as_deref()), (1, Some("0")));
    assert_eq!(db.historical_revision().unwrap(), 1);
}
