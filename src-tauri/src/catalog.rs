use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::pricing::Price;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Catalog {
    pub version: String,
    pub entries: Vec<CatalogEntry>,
    pub aliases: Vec<Alias>,
    pub multipliers: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CatalogEntry {
    pub layer: Layer,
    pub source: String,
    pub model: String,
    pub rule: Rule,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum Layer {
    Manual,
    Public,
    Builtin,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Rule {
    Rates([String; 4]),
    Deleted,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Alias {
    pub source: String,
    pub raw: String,
    pub canonical: String,
    pub evidence: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Decision {
    Priced { price: Price, matched: MatchInfo },
    Deleted { matched: MatchInfo },
    Missing,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MatchInfo {
    pub layer: Layer,
    pub raw_model: String,
    pub matched_key: String,
    pub by: MatchedBy,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum MatchedBy {
    Raw,
    Canonical { evidence: String },
}

impl Catalog {
    /// Normalize rule order for immutable version comparison, preserving keys and decimal text.
    pub fn validated(&self) -> Result<Catalog, String> {
        nonblank("catalog version", &self.version)?;
        for entry in &self.entries {
            nonblank("entry source", &entry.source)?;
            nonblank("entry model", &entry.model)?;
            if let Rule::Rates(rates) = &entry.rule {
                for (index, rate) in rates.iter().enumerate() {
                    Price::validate_decimal(rate).map_err(|error| {
                        format!(
                            "invalid rate {index} for {:?}/{:?}: {error}",
                            entry.source, entry.model
                        )
                    })?;
                }
            }
        }
        for alias in &self.aliases {
            nonblank("alias source", &alias.source)?;
            nonblank("alias raw model", &alias.raw)?;
            nonblank("alias canonical model", &alias.canonical)?;
            nonblank("alias evidence", &alias.evidence)?;
        }
        for (source, multiplier) in &self.multipliers {
            nonblank("multiplier source", source)?;
            Price::validate_decimal(multiplier)
                .map_err(|error| format!("invalid multiplier for {source:?}: {error}"))?;
        }

        let mut catalog = self.clone();
        catalog
            .entries
            .sort_unstable_by(|a, b| a.key().cmp(&b.key()));
        catalog
            .aliases
            .sort_unstable_by(|a, b| a.key().cmp(&b.key()));
        if let Some(pair) = catalog
            .entries
            .windows(2)
            .find(|pair| pair[0].key() == pair[1].key())
        {
            let (layer, source, model) = pair[0].key();
            return Err(format!("duplicate {layer:?} rule for {source:?}/{model:?}"));
        }
        if let Some(pair) = catalog
            .aliases
            .windows(2)
            .find(|pair| pair[0].key() == pair[1].key())
        {
            let (source, raw) = pair[0].key();
            return Err(format!(
                "duplicate or conflicting alias for {source:?}/{raw:?}"
            ));
        }
        Ok(catalog)
    }

    /// Resolve against the sorted snapshot returned by `validated`.
    pub(crate) fn resolve(&self, source: &str, raw_model: Option<&str>) -> Decision {
        let Some(raw) = raw_model else {
            return Decision::Missing;
        };
        // The canonical name is tried once as a key, never as another alias.
        let alias = self
            .aliases
            .binary_search_by(|alias| alias.key().cmp(&(source, raw)))
            .ok()
            .map(|index| &self.aliases[index]);
        for layer in [Layer::Manual, Layer::Public, Layer::Builtin] {
            if let Some(entry) = self.find(layer, source, raw) {
                return self.decide(entry, raw, MatchedBy::Raw);
            }
            if let Some(alias) = alias
                && let Some(entry) = self.find(layer, source, &alias.canonical)
            {
                return self.decide(
                    entry,
                    raw,
                    MatchedBy::Canonical {
                        evidence: alias.evidence.clone(),
                    },
                );
            }
        }
        Decision::Missing
    }

    fn find(&self, layer: Layer, source: &str, model: &str) -> Option<&CatalogEntry> {
        self.entries
            .binary_search_by(|entry| entry.key().cmp(&(layer, source, model)))
            .ok()
            .map(|index| &self.entries[index])
    }

    fn decide(&self, entry: &CatalogEntry, raw: &str, by: MatchedBy) -> Decision {
        let matched = MatchInfo {
            layer: entry.layer,
            raw_model: raw.into(),
            matched_key: entry.model.clone(),
            by,
        };
        match &entry.rule {
            Rule::Deleted => Decision::Deleted { matched },
            Rule::Rates(rates) => Decision::Priced {
                price: Price {
                    version: self.version.clone(),
                    price_key: entry.model.clone(),
                    rates: rates.clone(),
                    multiplier: self
                        .multipliers
                        .get(&entry.source)
                        .cloned()
                        .unwrap_or_else(|| "1".into()),
                },
                matched,
            },
        }
    }
}

impl CatalogEntry {
    fn key(&self) -> (Layer, &str, &str) {
        (self.layer, &self.source, &self.model)
    }
}

impl Alias {
    fn key(&self) -> (&str, &str) {
        (&self.source, &self.raw)
    }
}

fn nonblank(field: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("{field} must not be blank"));
    }
    Ok(())
}
