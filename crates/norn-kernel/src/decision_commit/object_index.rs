use std::collections::BTreeMap;

use norn_ir::{ObjectTypeDef, ObjectTypeName};

use super::TypeCatalog;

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

impl TypeCatalog<'_> {
    /// Whether `object_type`, a supertype, or an interface one of them
    /// implements (or extends) declares a consumption discipline other than
    /// unrestricted.
    pub(crate) fn restricts_consumption(&self, object_type: &ObjectTypeName) -> bool {
        let lookup = |name: &norn_ir::InterfaceName| self.interfaces.get(name.as_str()).copied();
        self.ancestry(object_type).into_iter().any(|def| {
            !def.consumption.is_unrestricted()
                || def.implements.iter().filter_map(lookup).any(|interface| {
                    !interface.consumption.is_unrestricted()
                        || norn_expr::env::interface_lineage(interface, lookup)
                            .ok()
                            .into_iter()
                            .flatten()
                            .any(|parent| !parent.consumption.is_unrestricted())
                })
        })
    }
}
