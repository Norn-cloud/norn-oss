#![doc = " Links (\"links with cardinality"]
#![doc = " declared on both ends, inverses, and optional link properties\", 2026-09-25"]
#![doc = " §2 \"`Relation` (with `Role`s; link properties as today)\")."]
#![doc = ""]
#![doc = " A [`Link`] is a directional relation declared on its source object type"]
#![doc = " (Gel/LinkML style): a [`LinkId`] that names the forward role (`customer`"]
#![doc = " on `commerce.SalesOrder`), a target object type or interface, a"]
#![doc = " [`LinkCardinality`] for both ends, an optional `inverse` role name that"]
#![doc = " the target traverses back by (`orders` on `crm.Customer`), and optional"]
#![doc = " link properties (relationship attributes, reusing [`Property`])."]
#![doc = ""]
#![doc = " One relation is declared once. Its two roles are the link id (a member of"]
#![doc = " the source type) and the inverse (a member of the target type); both are"]
#![doc = " directional names that AccessIR `rel(...)` and link traversal resolve on"]
#![doc = " the type they start from. The inverse is derived, never declared a second"]
#![doc = " time on the target, so the two ends cannot disagree."]
#![doc = ""]
#![doc = " Every rule (role grammar, resolvable targets, member collisions, narrowing"]
#![doc = " overrides, interface conformance, namespaces) is a `norn-checker`"]
#![doc = " diagnostic, not a decode error."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::object::{MEMBER_ID_PATTERN, ObjectTypeName, Property};
use super::property::is_false;

#[doc = " A role name of a link: the link id on the source type, or the inverse"]
#[doc = " on the target type. Same grammar as a property id"]
#[doc = " ([`MEMBER_ID_PATTERN`]); properties, links, and inverse roles share one"]
#[doc = " member name space per object type."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct LinkId(#[schemars(regex(pattern = MEMBER_ID_PATTERN))] pub String);

impl LinkId {
    #[doc = " The id as a string slice."]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[doc = " How many objects one end of a link may relate to (Gel `single`/`multi`)."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum Multiplicity {
    #[doc = " At most one."]
    One,
    #[doc = " Any number."]
    Many,
}

#[doc = " The cardinality of a link, declared on both ends."]
#[doc = ""]
#[doc = " `to` and `from` together give the relation's shape: `one`/`one` is 1:1,"]
#[doc = " `one`/`many` is N:1 from the source (1:N from the target), and"]
#[doc = " `many`/`many` is N:M. `required` is Gel's `required`: every source object"]
#[doc = " links to at least one target."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkCardinality {
    #[doc = " How many targets one source object links to."]
    pub to: Multiplicity,
    #[doc = " How many source objects link to one target: the multiplicity of the"]
    #[doc = " inverse role."]
    pub from: Multiplicity,
    #[doc = " Whether every source object links to at least one target. Defaults to"]
    #[doc = " `false`; the canonical form omits `false`."]
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
}

crate::members::ir_types! {
    #[doc = " One link of an object type (or of an extension of one)."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Link {
        #[doc = " The forward role: unique among the source type's members"]
        #[doc = " (properties, links, and inverse roles)."]
        pub id: LinkId,
        opt pub description: String,
        #[doc = " The object type or interface linked to (they share one name space)."]
        #[doc = " A link to an interface admits every type that implements it."]
        pub target: ObjectTypeName,
        #[doc = " Multiplicity of both ends, and whether the link is required."]
        pub cardinality: LinkCardinality,
        #[doc = " Whether this forward role must be acyclic in the final cell graph."]
        #[doc = " Omitted means false. Subtype overrides must preserve true."]
        #[serde(default, skip_serializing_if = "is_false")]
        pub acyclic: bool,
        #[doc = " The inverse role: the member of the target (and of every subtype or"]
        #[doc = " implementor of it) that traverses back to the source, with the"]
        #[doc = " multiplicity `cardinality.from`. Omitted: the relation is traversed"]
        #[doc = " only forward by name."]
        opt pub inverse: LinkId,
        #[doc = " Link properties: attributes of each link instance (a relationship"]
        #[doc = " object), with the shape of object type properties. Omitted when"]
        #[doc = " empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub properties: Vec<Property>,
    }

    #[doc = " One required link of an interface: every implementing type has a link"]
    #[doc = " with this id whose target and cardinality narrow the requirement's."]
    #[doc = ""]
    #[doc = " A requirement names no inverse and no link properties: an interface is a"]
    #[doc = " read contract on the implementing type, and cannot add members to the"]
    #[doc = " target."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct InterfaceLink {
        #[doc = " Unique id among the interface's requirements; never contains `__`."]
        pub id: LinkId,
        opt pub description: String,
        #[doc = " The widest target an implementing link may have: an object type (or"]
        #[doc = " a subtype of it) or an interface (or a type implementing it)."]
        pub target: ObjectTypeName,
        #[doc = " The widest cardinality an implementing link may have."]
        pub cardinality: LinkCardinality,
    }
}
