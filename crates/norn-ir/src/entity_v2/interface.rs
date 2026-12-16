#![doc = " Interfaces (2026-09-25 §27)."]
#![doc = ""]
#![doc = " An [`InterfaceDef`] is a named contract of required properties that"]
#![doc = " several object types implement (`party.Party`, `commerce.Item`): the unit"]
#![doc = " Norn Core maps source systems to (\"map interfaces, not systems\"). An"]
#![doc = " implementing type declares, or inherits, a property with each required id"]
#![doc = " whose type narrows the requirement's; the requirement's constraints then"]
#![doc = " apply to that property too. Likewise each required link id names a link"]
#![doc = " of the type whose target and cardinality narrow the requirement's"]
#![doc = ""]
#![doc = " Interfaces may extend other interfaces. Every rule"]
#![doc = " (names, conformance, conflicting requirements) is a `norn-checker`"]
#![doc = " diagnostic, not a decode error."]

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
    #[doc = " The name as a string slice."]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[doc = " The interface's domain namespace: every segment before the last `.`."]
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
    #[doc = " Owners of an admitted contract, parents first, each name once."]
    #[doc = " This is a data projection, not admission: missing definitions are"]
    #[doc = " omitted and repeated names stop traversal. Validate the complete"]
    #[doc = " artifact set before using the projected contract."]
    #[must_use]
    pub fn contract_owners<'a>(
        &'a self,
        lookup: impl Fn(&InterfaceName) -> Option<&'a Self>,
    ) -> Vec<&'a Self> {
        let mut pending = vec![(self, false)];
        let mut seen = std::collections::BTreeSet::new();
        let mut owners = Vec::new();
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
