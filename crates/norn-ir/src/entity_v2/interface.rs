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
        let mut owners = Vec::new();
        self.add_owners(&lookup, &mut std::collections::BTreeSet::new(), &mut owners);
        owners
    }

    fn add_owners<'a>(
        &'a self,
        lookup: &impl Fn(&InterfaceName) -> Option<&'a Self>,
        seen: &mut std::collections::BTreeSet<&'a InterfaceName>,
        owners: &mut Vec<&'a Self>,
    ) {
        let mut pending = vec![(self, false)];
        while let Some((definition, exiting)) = pending.pop() {
            if exiting {
                owners.push(definition);
            } else if seen.insert(&definition.name) {
                pending.push((definition, true));
                pending.extend(
                    definition
                        .extends
                        .iter()
                        .rev()
                        .filter_map(|name| lookup(name).map(|parent| (parent, false))),
                );
            }
        }
    }

    pub fn required_owners<'a, 'r>(
        roots: impl IntoIterator<Item = &'r InterfaceName>,
        lookup: impl Fn(&InterfaceName) -> Option<&'a Self>,
    ) -> Result<Vec<&'a Self>, InterfaceName> {
        let mut seen = std::collections::BTreeSet::new();
        let mut owners = Vec::new();
        for root in roots {
            let definition = lookup(root).ok_or_else(|| root.clone())?;
            definition.add_owners(&lookup, &mut seen, &mut owners);
        }
        Ok(owners)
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
