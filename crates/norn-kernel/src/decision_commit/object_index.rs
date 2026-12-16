use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{InterfaceDef, InterfaceName, ObjectTypeDef, ObjectTypeName};

use super::TypeCatalog;

#[doc = " The complete contract lineage, parents first and this interface last."]
#[doc = " Shared ancestors in a diamond occur once, in declared parent order."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns the first missing or cyclic interface name; callers must not use a"]
#[doc = " partial lineage."]
pub(super) fn interface_lineage<'a>(
    definition: &'a InterfaceDef,
    lookup: impl Fn(&InterfaceName) -> Option<&'a InterfaceDef>,
) -> Result<Vec<&'a InterfaceDef>, InterfaceName> {
    let mut pending = vec![(definition, false)];
    let mut active = BTreeSet::new();
    let mut complete = BTreeSet::new();
    let mut lineage = Vec::new();
    while let Some((current, exiting)) = pending.pop() {
        if exiting {
            active.remove(&current.name);
            complete.insert(&current.name);
            lineage.push(current);
        } else if !BTreeSet::contains(&complete, &current.name) {
            if !active.insert(&current.name) {
                return Err(current.name.clone());
            }
            pending.push((current, true));
            for parent in current.extends.iter().rev() {
                pending.push((lookup(parent).ok_or_else(|| parent.clone())?, false));
            }
        }
    }
    Ok(lineage)
}

#[doc = " A cell retains its index with the model. Other callers can let the catalog index it."]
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
    #[doc = " Whether `object_type`, a supertype, or an interface one of them"]
    #[doc = " implements (or extends) declares a consumption discipline other than"]
    #[doc = " unrestricted."]
    pub(crate) fn restricts_consumption(&self, object_type: &ObjectTypeName) -> bool {
        let lookup = |name: &norn_ir::InterfaceName| self.interfaces.get(name.as_str()).copied();
        self.ancestry(object_type).into_iter().any(|def| {
            !def.consumption.is_unrestricted()
                || def.implements.iter().filter_map(lookup).any(|interface| {
                    !interface.consumption.is_unrestricted()
                        || interface_lineage(interface, lookup)
                            .ok()
                            .into_iter()
                            .flatten()
                            .any(|parent| !parent.consumption.is_unrestricted())
                })
        })
    }
}
