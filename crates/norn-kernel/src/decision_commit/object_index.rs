use std::collections::BTreeMap;

use norn_ir::{InterfaceDef, InterfaceName, ObjectTypeDef, ObjectTypeName};

use super::TypeCatalog;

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

impl<'a> TypeCatalog<'a> {
    pub(crate) fn invariant_types(
        &self,
        object_type: &ObjectTypeName,
    ) -> Option<Vec<&'a ObjectTypeDef>> {
        if !self.contains(object_type)
            && ((self.types.len() == 0 && self.interfaces.is_empty())
                || crate::KernelRecordKind::from_name(object_type.as_str()).is_some())
        {
            return Some(Vec::new());
        }
        self.project_ancestry(object_type, |def| def)
    }

    pub(crate) fn invariant_interfaces(
        &self,
        types: &[&ObjectTypeDef],
    ) -> Result<Vec<&'a InterfaceDef>, InterfaceName> {
        InterfaceDef::required_owners(types.iter().flat_map(|def| &def.implements), |name| {
            self.interfaces.get(name.as_str()).copied()
        })
    }

    pub(crate) fn restricts_consumption(&self, object_type: &ObjectTypeName) -> bool {
        let lookup = |name: &norn_ir::InterfaceName| self.interfaces.get(name.as_str()).copied();
        self.ancestry(object_type).into_iter().any(|def| {
            !def.consumption.is_unrestricted()
                || def.implements.iter().filter_map(lookup).any(|interface| {
                    !interface.consumption.is_unrestricted()
                        || InterfaceDef::required_owners([&interface.name], lookup)
                            .ok()
                            .into_iter()
                            .flatten()
                            .any(|parent| !parent.consumption.is_unrestricted())
                })
        })
    }
}
