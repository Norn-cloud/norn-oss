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
    pub(crate) fn required_interfaces(
        &self,
        object_type: &ObjectTypeName,
    ) -> Result<Vec<&'a InterfaceDef>, InterfaceName> {
        let stated = self
            .stated_interfaces
            .and_then(|types| types.get(object_type.as_str()))
            .into_iter()
            .flatten()
            .filter(|name| self.interfaces.contains_key(name.as_str()));
        InterfaceDef::required_owners(
            self.ancestry(object_type)
                .into_iter()
                .flat_map(|def| &def.implements)
                .chain(stated),
            |name| self.interfaces.get(name.as_str()).copied(),
        )
    }

    pub(crate) fn interface_holders(
        &self,
        interface: &InterfaceName,
    ) -> Result<&[ObjectTypeName], InterfaceName> {
        let holders = self
            .work
            .interface_holders
            .get_or_init(|| self.derive_interface_holders())
            .as_ref()
            .map_err(Clone::clone)?;
        holders
            .get(interface.as_str())
            .map(Vec::as_slice)
            .ok_or_else(|| interface.clone())
    }

    fn derive_interface_holders(
        &self,
    ) -> Result<BTreeMap<String, Vec<ObjectTypeName>>, InterfaceName> {
        let mut holders = BTreeMap::<String, Vec<ObjectTypeName>>::new();
        for def in self.types.values() {
            let above = match &def.extends {
                Some(parent) => self.required_interfaces(parent)?,
                None => Vec::new(),
            };
            for interface in self.required_interfaces(&def.name)? {
                if !above.iter().any(|held| held.name == interface.name) {
                    let held = holders.entry(interface.name.as_str().to_owned());
                    held.or_default().push(def.name.clone());
                }
            }
        }
        Ok(holders)
    }

    pub(crate) fn restricts_consumption(&self, object_type: &ObjectTypeName) -> bool {
        let lookup = |name: &InterfaceName| self.interfaces.get(name.as_str()).copied();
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
