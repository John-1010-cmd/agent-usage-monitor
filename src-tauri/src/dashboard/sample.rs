use crate::{
    catalog::{Catalog, CatalogEntry, Layer, Rule},
    dashboard::ReadError,
    ledger::{Batch, Candidate, Ledger},
    pricing::Tokens,
};

pub fn sample_ledger() -> Result<Ledger, ReadError> {
    let fixtures = [
        (
            "kimi",
            "sample-kimi",
            Tokens {
                total_input: Some(550),
                cache_read: Some(400),
                cache_write: Some(50),
                output: Some(20),
                ..Tokens::default()
            },
        ),
        (
            "kimi",
            "sample-kimi-cache",
            Tokens {
                new_input: Some(0),
                cache_read: Some(8),
                cache_write: Some(0),
                output: Some(0),
                ..Tokens::default()
            },
        ),
        (
            "codex",
            "sample-codex",
            Tokens {
                total_input: Some(550),
                output: Some(20),
                ..Tokens::default()
            },
        ),
        (
            "codex",
            "sample-codex-output",
            Tokens {
                output: Some(1),
                ..Tokens::default()
            },
        ),
    ];
    let catalog = Catalog {
        version: "synthetic-dashboard-v1".into(),
        entries: fixtures
            .iter()
            .map(|&(source, model, _)| CatalogEntry {
                layer: Layer::Builtin,
                source: source.into(),
                model: model.into(),
                rule: Rule::Rates(["2", "0.2", "2.5", "10"].map(String::from)),
            })
            .collect(),
        multipliers: [("kimi".into(), "1".into()), ("codex".into(), "1".into())].into(),
        ..Catalog::default()
    };
    let unavailable = |_| ReadError::LedgerUnavailable;
    let ledger = Ledger::open(":memory:").map_err(unavailable)?;
    ledger.activate_catalog(&catalog).map_err(unavailable)?;

    let stream = "synthetic-dashboard";
    for (index, (source, model, tokens)) in fixtures.into_iter().enumerate() {
        let from = ledger.cursor(source, stream).map_err(unavailable)?;
        ledger
            .commit(Batch {
                source,
                stream,
                from,
                through: from + 1,
                events: &[Candidate {
                    key: format!("sample-event-{index}"),
                    revision: 1,
                    occurred_at_ms: Some(1_735_689_600_000 + index as i64 * 60_000),
                    session: Some(format!("sample-session-{index}")),
                    raw_model: Some(model.into()),
                    tokens,
                    ..Candidate::default()
                }],
                states: &[],
            })
            .map_err(unavailable)?;
    }
    Ok(ledger)
}
