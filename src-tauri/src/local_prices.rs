use crate::{
    catalog::{Catalog, CatalogEntry, Decision, Layer, Rule},
    json_object::Object,
    ledger::Ledger,
    pricing::{Decimal, Tokens},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{fmt::Write, path::Path};

pub(crate) const LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Load {
    Builtin,
    Override,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Storage,
    Unsafe,
    Io,
    TooLarge,
    Invalid,
}

// Missing optional fields are allowed; explicit null is not a price or deletion.
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prices {
    entries: Vec<Object<Entry>>,
    #[serde(default, deserialize_with = "present")]
    multipliers: Option<Object<Multipliers>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Multipliers {
    #[serde(default, deserialize_with = "present")]
    kimi: Option<String>,
    #[serde(default, deserialize_with = "present")]
    codex: Option<String>,
    #[serde(default, deserialize_with = "present")]
    claude: Option<String>,
    #[serde(default, deserialize_with = "present")]
    antigravity_app: Option<String>,
    #[serde(default, deserialize_with = "present")]
    antigravity_ide: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    source: String,
    model: String,
    #[serde(default, deserialize_with = "present")]
    rates: Option<[String; 4]>,
    #[serde(default, deserialize_with = "present")]
    delete: Option<bool>,
}

pub(crate) fn compose(base: &Catalog, bytes: &[u8]) -> Result<Catalog, Error> {
    let Object(prices) =
        serde_json::from_slice::<Object<Prices>>(bytes).map_err(|_| Error::Invalid)?;
    let mut catalog = base.clone();
    for Object(Entry {
        source,
        model,
        rates,
        delete,
    }) in prices.entries
    {
        if !crate::sync::Source::ALL.iter().any(|s| s.name() == source)
            || model.trim() != model
            || model.len() > 256
            || model.chars().any(char::is_control)
        {
            return Err(Error::Invalid);
        }
        let rule = match (rates, delete) {
            (Some(rates), None) => Rule::Rates(rates),
            (None, Some(true)) => Rule::Deleted,
            _ => return Err(Error::Invalid),
        };
        catalog.entries.push(CatalogEntry {
            layer: Layer::Manual,
            source,
            model,
            rule,
        });
    }
    if let Some(Object(m)) = prices.multipliers {
        for (source, value) in [
            ("kimi", m.kimi),
            ("codex", m.codex),
            ("claude", m.claude),
            ("antigravity_app", m.antigravity_app),
            ("antigravity_ide", m.antigravity_ide),
        ] {
            if let Some(value) = value {
                catalog.multipliers.insert(source.into(), value);
            }
        }
    }
    let mut catalog = catalog.validated().map_err(|_| Error::Invalid)?;
    validate_prices(&mut catalog)?;
    let content = serde_json::to_vec(&catalog).map_err(|_| Error::Invalid)?;
    catalog.version = "local-v1-".into();
    for byte in Sha256::digest(content) {
        write!(catalog.version, "{byte:02x}").expect("String writes cannot fail");
    }
    Ok(catalog)
}

// Validation of a decimal alone does not prove that a single token can be
// priced with its multiplier and the per-million conversion. Resolve effective
// rules through the same layer, alias and deletion logic used when booking.
fn validate_prices(catalog: &mut Catalog) -> Result<(), Error> {
    let unit = Tokens {
        new_input: Some(1),
        cache_read: Some(1),
        cache_write: Some(1),
        output: Some(1),
        total_input: None,
    };
    // Resolve clones the multiplier for every model. Bound that work even if
    // the file contains very long zero padding, but preserve original audit text.
    let original = std::mem::take(&mut catalog.multipliers);
    for (key, text) in &original {
        let value = Decimal::parse(text).map_err(|_| Error::Invalid)?;
        catalog.multipliers.insert(key.clone(), value.render());
    }
    let direct = catalog.entries.iter().map(|e| (&e.source, &e.model));
    let aliases = catalog.aliases.iter().map(|a| (&a.source, &a.raw));
    for (source, model) in direct.chain(aliases) {
        if let Decision::Priced { price, .. } = catalog.resolve(source, Some(model)) {
            price.estimate(&unit).map_err(|_| Error::Invalid)?;
        }
    }
    catalog.multipliers = original;
    Ok(())
}

#[cfg(unix)]
pub(crate) mod store;
#[cfg(target_os = "macos")]
pub use store::reference::candidate_prices;

#[cfg(not(unix))]
mod store {
    pub(super) fn read(_: &std::path::Path) -> Result<Option<Vec<u8>>, super::Error> {
        Err(super::Error::Unsafe)
    }
    pub(super) fn replace(_: &std::path::Path, _: &[u8]) -> Result<(), super::Error> {
        Err(super::Error::Unsafe)
    }
}

pub fn reload(ledger: &Ledger, directory: &Path, base: &Catalog) -> Result<Load, Error> {
    let (catalog, load) = match store::read(directory)? {
        Some(bytes) => (compose(base, &bytes)?, Load::Override),
        None => (base.clone(), Load::Builtin),
    };
    ledger
        .activate_catalog(&catalog)
        .map_err(|_| Error::Storage)?;
    Ok(load)
}

/// Validate and replace the local input. Call `reload` separately to activate it.
pub fn write_atomic(directory: &Path, base: &Catalog, bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() as u64 > LIMIT {
        return Err(Error::TooLarge);
    }
    compose(base, bytes)?;
    store::replace(directory, bytes)
}
