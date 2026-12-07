use std::collections::BTreeMap;

use norn_ir::ObjectTypeDef;

/// A cell retains its index with the model. Other callers can let the catalog index it.
#[derive(Debug, Clone)]
pub(super) enum ObjectTypeIndex<'a> {
    Built(BTreeMap<&'a str, &'a ObjectTypeDef>),
    Borrowed(&'a BTreeMap<String, ObjectTypeDef>),
}

impl Default for ObjectTypeIndex<'_> {
    fn default() -> Self {
        Self::Built(BTreeMap::new())
    }
}

impl<'a> ObjectTypeIndex<'a> {
    pub(super) fn get(&self, name: &str) -> Option<&'a ObjectTypeDef> {
        match self {
            Self::Built(types) => types.get(name).copied(),
            Self::Borrowed(types) => types.get(name),
        }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Built(types) => types.len(),
            Self::Borrowed(types) => types.len(),
        }
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &'a ObjectTypeDef> {
        let (built, borrowed) = match self {
            Self::Built(types) => (Some(types.values().copied()), None),
            Self::Borrowed(types) => (None, Some(types.values())),
        };
        built
            .into_iter()
            .flatten()
            .chain(borrowed.into_iter().flatten())
    }
}
