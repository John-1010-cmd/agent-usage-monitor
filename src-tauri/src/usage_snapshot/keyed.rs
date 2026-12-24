//! Encode identity digests as pairs. JSON objects require string keys, and
//! serializing the input identifier instead of its digest is never acceptable.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

type Key = [u8; 32];

pub(crate) fn serialize<S: Serializer, V: Serialize>(
    map: &BTreeMap<Key, V>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(map.iter())
}

pub(crate) fn deserialize<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
    deserializer: D,
) -> Result<BTreeMap<Key, V>, D::Error> {
    let pairs = Vec::<(Key, V)>::deserialize(deserializer)?;
    let count = pairs.len();
    let map: BTreeMap<_, _> = pairs.into_iter().collect();
    if map.len() != count {
        return Err(serde::de::Error::custom("duplicate identity"));
    }
    Ok(map)
}
