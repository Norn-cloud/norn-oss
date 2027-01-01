use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{self, MapAccess, Visitor};

struct StrictMap<T>(BTreeMap<String, T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for StrictMap<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MapVisitor<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for MapVisitor<T> {
            type Value = StrictMap<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map with unique string keys")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut values = BTreeMap::new();
                while let Some((key, value)) = access.next_entry::<String, T>()? {
                    if values.insert(key.clone(), value).is_some() {
                        return Err(de::Error::custom(format!("duplicate key {key}")));
                    }
                }
                Ok(StrictMap(values))
            }
        }

        deserializer.deserialize_map(MapVisitor(std::marker::PhantomData))
    }
}

pub(super) fn unique_keys<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, T>, D::Error> {
    StrictMap::deserialize(deserializer).map(|StrictMap(values)| values)
}

pub(crate) fn parse_contracts(
    source: &str,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
    let StrictMap(modules): StrictMap<StrictMap<String>> = serde_json::from_str(source)
        .map_err(|error| format!("{}: {error}", super::PINNED_CONTRACTS))?;
    if modules.is_empty()
        || modules.iter().any(|(path, predicates)| {
            std::path::Path::new(path)
                .extension()
                .is_none_or(|ext| ext != "rs")
                || predicates.0.is_empty()
                || predicates.0.iter().any(|(name, body)| {
                    name.trim().is_empty()
                        || name.trim() != name
                        || body.trim().is_empty()
                        || body.trim() != body
                })
        })
    {
        return Err(format!(
            "{}: empty or malformed contract registry",
            super::PINNED_CONTRACTS
        ));
    }
    Ok(modules
        .into_iter()
        .map(|(path, values)| (path, values.0))
        .collect())
}
