//! Shared crate-internal numeric, entity-index, property-catalog, JSON and
//! error-formatting helpers for both default and `--no-default-features` builds.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{JsonValue, ObjectTypeDef, PropertyConstraints, PropertyType, PropertyTypeDef};

pub(crate) const ZERO_SNAP_TOL: f64 = 1e-13;

pub(crate) fn usize_to_f64(value: usize) -> f64 {
    let (mut rem, mut acc, mut scale) =
        (u64::try_from(value).unwrap_or(u64::MAX), 0.0_f64, 1.0_f64);
    while rem > 0 {
        acc += f64::from(u32::try_from(rem & 0xFFFF_FFFF).unwrap_or(0)) * scale;
        rem = rem.checked_shr(32).unwrap_or(0);
        scale *= 4_294_967_296.0;
    }
    acc
}

pub(crate) fn normalize_float(value: f64) -> f64 {
    if value.abs() <= ZERO_SNAP_TOL {
        0.0
    } else {
        value
    }
}

pub(crate) fn canonical_value(value: f64) -> f64 {
    let norm = normalize_float(value);
    if (norm - norm.round()).abs() <= 1e-10 {
        normalize_float(norm.round())
    } else {
        norm
    }
}

pub(crate) fn json_object<const N: usize>(entries: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}

pub(crate) fn json_string(value: impl AsRef<str>) -> JsonValue {
    JsonValue::String(value.as_ref().to_owned())
}

pub(crate) fn json_array(entries: impl Iterator<Item = JsonValue>) -> JsonValue {
    JsonValue::Array(entries.collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChainFault<'a> {
    Cycle(&'a str),
    Missing { child: &'a str, supertype: &'a str },
    TooDeep(&'a str),
}

pub(crate) struct EntityIndex<'a> {
    pub(crate) by_name: BTreeMap<&'a str, &'a ObjectTypeDef>,
    pub(crate) duplicates: BTreeSet<&'a str>,
}

impl<'a> EntityIndex<'a> {
    pub(crate) fn from_defs(defs: &'a [ObjectTypeDef]) -> Self {
        let (mut by_name, mut duplicates) = (BTreeMap::new(), BTreeSet::new());
        for def in defs {
            let name = def.name.as_str();
            if by_name.contains_key(name) {
                duplicates.insert(name);
            } else {
                by_name.insert(name, def);
            }
        }
        Self {
            by_name,
            duplicates,
        }
    }

    pub(crate) fn unique_only(defs: &'a [ObjectTypeDef]) -> Self {
        let mut index = Self::from_defs(defs);
        for &dup in &index.duplicates {
            index.by_name.remove(dup);
        }
        index
    }

    pub(crate) fn get(&self, name: &str) -> Option<&'a ObjectTypeDef> {
        self.by_name.get(name).copied()
    }

    pub(crate) fn walk_extends(
        &self,
        start: &'a str,
        include_self: bool,
        max_depth: Option<usize>,
    ) -> (Vec<&'a ObjectTypeDef>, Option<ChainFault<'a>>) {
        let Some(first) = self.get(start) else {
            return (
                Vec::new(),
                Some(ChainFault::Missing {
                    child: start,
                    supertype: start,
                }),
            );
        };
        let mut visited = BTreeSet::from([first.name.as_str()]);
        let mut chain = if include_self {
            vec![first]
        } else {
            Vec::new()
        };
        let mut current = first;
        while let Some(parent) = current.extends.as_ref() {
            let parent_name = parent.as_str();
            let Some(parent_def) = self.get(parent_name) else {
                let child = current.name.as_str();
                return (
                    chain,
                    Some(ChainFault::Missing {
                        child,
                        supertype: parent_name,
                    }),
                );
            };
            if !visited.insert(parent_def.name.as_str()) {
                return (chain, Some(ChainFault::Cycle(start)));
            }
            if max_depth.is_some_and(|limit| chain.len() >= limit) {
                return (chain, Some(ChainFault::TooDeep(start)));
            }
            chain.push(parent_def);
            current = parent_def;
        }
        (chain, None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RefFault<'a> {
    Cycle(&'a str),
    Duplicate(&'a str),
    Missing(&'a str),
    TooDeep(&'a str),
}

pub(crate) struct PropertyCatalog<'a> {
    pub(crate) by_name: BTreeMap<&'a str, &'a PropertyTypeDef>,
    pub(crate) duplicates: BTreeSet<&'a str>,
}

fn is_duplicate(duplicates: &BTreeSet<&str>, key: &str) -> bool {
    duplicates.contains(key)
}

impl<'a> PropertyCatalog<'a> {
    pub(crate) fn unique_only(defs: &'a [PropertyTypeDef]) -> Self {
        let (mut by_name, mut duplicates) = (BTreeMap::new(), BTreeSet::new());
        for def in defs {
            let name = def.name.as_str();
            if by_name.contains_key(name) || is_duplicate(&duplicates, name) {
                by_name.remove(name);
                duplicates.insert(name);
            } else {
                by_name.insert(name, def);
            }
        }
        Self {
            by_name,
            duplicates,
        }
    }

    pub(crate) fn resolve<'p>(
        &self,
        property_type: &'p PropertyType,
        max_depth: Option<usize>,
    ) -> Result<(&'p PropertyType, Vec<&'a PropertyConstraints>), RefFault<'p>>
    where
        'a: 'p,
    {
        let (mut current, mut visited, mut layers, mut depth) =
            (property_type, BTreeSet::new(), Vec::new(), 0_usize);
        loop {
            let PropertyType::Ref { name, .. } = current else {
                return Ok((current, layers));
            };
            let key = name.as_str();
            if !visited.insert(key) {
                return Err(RefFault::Cycle(key));
            }
            if is_duplicate(&self.duplicates, key) {
                return Err(RefFault::Duplicate(key));
            }
            let def = self.by_name.get(key).ok_or(RefFault::Missing(key))?;
            depth = depth.saturating_add(1);
            if max_depth.is_some_and(|limit| depth > limit) {
                return Err(RefFault::TooDeep(key));
            }
            layers.push(&def.constraints);
            current = &def.property_type;
        }
    }
}

macro_rules! impl_error_display {
    ($ty:ty { $($pat:pat => $fmt:literal $(, $arg:expr)* $(,)?);* $(;)? }) => {
        impl ::std::fmt::Display for $ty {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                match self {
                    $($pat => write!(f, $fmt $(, $arg)*),)*
                }
            }
        }
        impl ::std::error::Error for $ty {}
    };
}

pub(crate) use impl_error_display;
