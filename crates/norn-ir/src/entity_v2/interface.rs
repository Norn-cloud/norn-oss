use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::invariant::Invariant;
use super::lifecycle::Lifecycle;
use super::link::InterfaceLink;
use super::object::{ConsumptionMode, OBJECT_TYPE_NAME_PATTERN, PropertyId};
use super::property::{PropertyConstraints, PropertyType};
use super::status::ResourceStatus;
use crate::MarkingId;

#[doc = " Qualified name of an interface: the object type name grammar"]
#[doc = " ([`OBJECT_TYPE_NAME_PATTERN`], `party.Party`). Interfaces and object types"]
#[doc = " share one name space."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct InterfaceName(#[schemars(regex(pattern = OBJECT_TYPE_NAME_PATTERN))] pub String);

impl InterfaceName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn domain(&self) -> Option<&str> {
        self.0.rsplit_once('.').map(|(domain, _)| domain)
    }
}

crate::members::ir_types! {
    #[doc = " An interface: the properties and links every implementing object type"]
    #[doc = " has, and the invariants every such object satisfies."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct InterfaceDef {
        #[doc = " Unique name, across interfaces and object types."]
        pub name: InterfaceName,
        #[doc = " Declared concept role; omission inherits, then defaults to `thing`."]
        opt pub role: crate::ConceptRole,
        #[doc = " Parent contracts. All members, constraints, markings and invariants apply."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub extends: Vec<InterfaceName>,
        #[doc = " Interfaces mutually exclusive with this one; no interface or object type may inherit both. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub disjoint_with: Vec<InterfaceName>,
        opt pub description: String,
        #[doc = " The definition's resource status. Omitted means `active`."]
        #[serde(default, skip_serializing_if = "ResourceStatus::is_active")]
        pub status: ResourceStatus<InterfaceName>,
        #[doc = " Required properties, in presentation order. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub properties: Vec<InterfaceProperty>,
        #[doc = " Required links, in presentation order; their ids are distinct from"]
        #[doc = " the required property ids. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub links: Vec<InterfaceLink>,
        #[doc = " Classification markings inherited by every implementing property."]
        #[doc = " Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub markings: Vec<MarkingId>,
        #[doc = " Invariants every implementing object type satisfies, in addition to"]
        #[doc = " its own and inherited invariants. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub invariants: Vec<Invariant>,
        #[doc = " Lifecycles every implementing object type and child interface inherits with non-weakening narrowing. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub lifecycles: Vec<Lifecycle>,
        #[doc = " Substructural consumption discipline inherited monotonically by child interfaces and implementers. Omitted when `unrestricted`."]
        #[serde(default, skip_serializing_if = "ConsumptionMode::is_unrestricted")]
        pub consumption: ConsumptionMode,
    }
}

impl InterfaceDef {
    #[must_use]
    pub fn contract_owners<'a>(
        &'a self,
        lookup: impl Fn(&InterfaceName) -> Option<&'a Self>,
    ) -> Vec<&'a Self> {
        Self::collect_owners([Ok(self)], lookup, &mut None)
    }

    pub fn required_owners<'a, 'r>(
        roots: impl IntoIterator<Item = &'r InterfaceName>,
        lookup: impl Fn(&InterfaceName) -> Option<&'a Self>,
    ) -> Result<Vec<&'a Self>, InterfaceName> {
        let definitions = roots
            .into_iter()
            .map(|name| lookup(name).ok_or_else(|| name.clone()));
        let mut error = None;
        let owners = Self::collect_owners(definitions, &lookup, &mut error);
        match error {
            Some(missing) => Err(missing),
            None => Ok(owners),
        }
    }

    fn collect_owners<'a>(
        roots: impl IntoIterator<Item = Result<&'a Self, InterfaceName>>,
        lookup: impl Fn(&InterfaceName) -> Option<&'a Self>,
        error: &mut Option<InterfaceName>,
    ) -> Vec<&'a Self> {
        let mut active = BTreeSet::new();
        let mut complete = BTreeSet::new();
        let mut owners = Vec::new();
        let mut pending = Vec::new();
        for root in roots {
            pending.push((root, false));
            while let Some((node, exiting)) = pending.pop() {
                let current = match node {
                    Ok(def) => def,
                    Err(missing) => {
                        error.get_or_insert(missing);
                        continue;
                    }
                };
                if exiting {
                    active.remove(&current.name);
                    complete.insert(&current.name);
                    owners.push(current);
                } else if !BTreeSet::contains(&complete, &current.name) {
                    if !active.insert(&current.name) {
                        error.get_or_insert_with(|| current.name.clone());
                        continue;
                    }
                    pending.push((Ok(current), true));
                    for parent in current.extends.iter().rev() {
                        pending.push((lookup(parent).ok_or_else(|| parent.clone()), false));
                    }
                }
            }
        }
        owners
    }
}

crate::members::ir_types! {
    #[doc = " One required property of an interface: an id, a type an implementing"]
    #[doc = " property must narrow, and constraints that apply to it."]
    #[doc = ""]
    #[doc = " A requirement has no default and is never `computed`: an interface is a"]
    #[doc = " read contract, and an implementing type may satisfy it with a stored or a"]
    #[doc = " computed property."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct InterfaceProperty {
        #[doc = " Unique id within the interface; never contains `__`."]
        pub id: PropertyId,
        opt pub description: String,
        #[doc = " The widest type an implementing property may have."]
        #[serde(rename = "type")]
        pub property_type: PropertyType,
        #[doc = " Classification markings required of every implementing property."]
        #[doc = " Implementations may add markings but cannot remove these. Omitted when"]
        #[doc = " empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub markings: Vec<MarkingId>,
        #[doc = " Constraints every implementing property is held to. Omitted when"]
        #[doc = " empty."]
        #[serde(default, skip_serializing_if = "PropertyConstraints::is_empty")]
        pub constraints: PropertyConstraints,
    }
}
