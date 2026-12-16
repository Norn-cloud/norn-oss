#![doc = " EntityIR v2 vocabulary (extended by 2026-09-25 §2)."]
#![doc = ""]
#![doc = " An `entity` artifact carries one EntityIR v2 definition: an"]
#![doc = " [`object::ObjectTypeDef`] ([`crate::EntityRootV2`]), an"]
#![doc = " [`interface::InterfaceDef`], an [`extension::ObjectTypeExtension`], or a"]
#![doc = " catalog of [`property::PropertyTypeDef`]s; the v1 map-backed form"]
#![doc = " ([`crate::EntityRootV1`]) keeps its wire bytes and hashes, and"]
#![doc = " lowers it into these types. Validation of these types lives in"]
#![doc = " `norn-checker`."]
#![doc = ""]
#![doc = " - [`property`]: shared property types."]
#![doc = " - [`object`]: object types, properties, identity (single/composite keys"]
#![doc = "   and identity rules), defaults, and computed properties;"]
#![doc = "   single inheritance and implemented interfaces."]
#![doc = " - [`interface`], [`status`], [`extension`]: interfaces, resource status,"]
#![doc = "   and tenant/package extensions under an extension namespace."]
#![doc = " - [`link`], [`invariant`]: links with both-end cardinality, inverse roles,"]
#![doc = "   and link properties; required links on interfaces; extension links; and"]
#![doc = "   declared invariants."]
#![doc = " - [`lifecycle`]: declared lifecycles, the allowed transitions of an"]
#![doc = "   `enum` status property."]

use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};

use crate::marking::MarkingIr;
use crate::rule::JsonObject;

pub mod concept_role;
mod concept_role_wire;
pub mod extension;
pub mod interface;
pub mod invariant;
pub mod lifecycle;
mod lifecycle_meet;
pub mod link;
pub mod naming_series;
pub mod object;
pub mod property;
pub mod status;

#[doc = " `entityVersion` of an EntityIR v2 `entity` payload."]
pub const ENTITY_IR_V2_VERSION: &str = "2.0";

#[doc = " The EntityIR v2 definition members of an `entity` payload; a v2 payload"]
#[doc = " carries exactly one of them."]
pub const ENTITY_IR_V2_DEFINITION_MEMBERS: [&str; 5] = [
    "objectType",
    "interface",
    "objectTypeExtension",
    "propertyTypes",
    "markings",
];

#[doc = " The only `entityVersion` literal: EntityIR v2 ([`ENTITY_IR_V2_VERSION`])."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub enum EntityIrVersion {
    #[default]
    #[serde(rename = "2.0")]
    V2_0,
}

#[doc = " Who may mutate objects of an entity type."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum EntityMutationAuthority {
    #[doc = " Ordinary generic actions (the default when omitted)."]
    GenericAction {},
    #[doc = " Only commands of one hard-invariant domain engine."]
    DomainEngine { domain: EntityAuthorityDomain },
}

#[doc = " A hard-invariant domain that may own an entity type's mutations."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum EntityAuthorityDomain {
    Inventory,
    Accounting,
    Compliance,
    Settlement,
    Tax,
}

#[doc = " Typed payload of an EntityIR v2 `entity` artifact (one of the five v2 forms)."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum EntityRoot {
    #[doc = " v2: one object type."]
    V2(EntityRootV2),
    #[doc = " v2: one interface."]
    V2Interface(EntityInterfaceRootV2),
    #[doc = " v2: one extension of an object type another layer owns."]
    V2Extension(EntityExtensionRootV2),
    #[doc = " v2: a catalog of shared property types."]
    V2PropertyTypes(PropertyTypeCatalogRootV2),
    #[doc = " v2: a catalog of data markings."]
    V2Markings(MarkingCatalogRootV2),
}

impl EntityRoot {
    #[doc = " The object kind the artifact defines (`objectType.name`), or `None` for"]
    #[doc = " non-object-type EntityIR v2 forms."]
    #[must_use]
    pub fn object_kind(&self) -> Option<&str> {
        match self {
            Self::V2(root) => Some(root.object_type.name.as_str()),
            Self::V2Interface(_)
            | Self::V2Extension(_)
            | Self::V2PropertyTypes(_)
            | Self::V2Markings(_) => None,
        }
    }

    #[doc = " The declared mutation authority, if any (only an object type has one)."]
    #[must_use]
    pub const fn mutation_authority(&self) -> Option<&EntityMutationAuthority> {
        match self {
            Self::V2(root) => root.mutation_authority.as_ref(),
            Self::V2Interface(_)
            | Self::V2Extension(_)
            | Self::V2PropertyTypes(_)
            | Self::V2Markings(_) => None,
        }
    }
}

crate::members::ir_types! {
    #[doc = " EntityIR v2 payload of an `entity` artifact: one object type."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct EntityRootV2 {
        #[doc = " The form selector; always [`ENTITY_IR_V2_VERSION`]."]
        pub entity_version: EntityIrVersion,
        #[doc = " The object type."]
        pub object_type: object::ObjectTypeDef,
        #[doc = " Who may mutate objects of this type. Omitted: generic actions."]
        opt pub mutation_authority: EntityMutationAuthority,
        #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
        opt pub extensions: JsonObject,
    }

    #[doc = " EntityIR v2 payload of an `entity` artifact that carries one interface."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct EntityInterfaceRootV2 {
        #[doc = " The form selector; always [`ENTITY_IR_V2_VERSION`]."]
        pub entity_version: EntityIrVersion,
        #[doc = " The interface."]
        pub interface: interface::InterfaceDef,
        #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
        opt pub extensions: JsonObject,
    }

    #[doc = " EntityIR v2 payload of an `entity` artifact that carries one extension of"]
    #[doc = " an object type another layer owns."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct EntityExtensionRootV2 {
        #[doc = " The form selector; always [`ENTITY_IR_V2_VERSION`]."]
        pub entity_version: EntityIrVersion,
        #[doc = " The extension."]
        pub object_type_extension: extension::ObjectTypeExtension,
        #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
        opt pub extensions: JsonObject,
    }

    #[doc = " EntityIR v2 payload of an `entity` artifact that carries a catalog of"]
    #[doc = " shared property types."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct PropertyTypeCatalogRootV2 {
        #[doc = " The form selector; always [`ENTITY_IR_V2_VERSION`]."]
        pub entity_version: EntityIrVersion,
        #[doc = " The shared property types, in presentation order."]
        pub property_types: Vec<property::PropertyTypeDef>,
        #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
        opt pub extensions: JsonObject,
    }

    #[doc = " EntityIR v2 payload of an `entity` artifact that carries data marking"]
    #[doc = " definitions."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MarkingCatalogRootV2 {
        #[doc = " The form selector; always [`ENTITY_IR_V2_VERSION`]."]
        pub entity_version: EntityIrVersion,
        #[doc = " The marking definitions, in presentation order."]
        pub markings: Vec<MarkingIr>,
        #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
        opt pub extensions: JsonObject,
    }
}

#[doc = " Emit the JSON Schema of one shared property type definition"]
#[doc = " ([`property::PropertyTypeDef`])."]
#[must_use]
pub fn property_type_def_schema() -> Schema {
    schema_for!(property::PropertyTypeDef)
}

#[doc = " Emit the JSON Schema of one object type definition"]
#[doc = " ([`object::ObjectTypeDef`])."]
#[must_use]
pub fn object_type_def_schema() -> Schema {
    schema_for!(object::ObjectTypeDef)
}

#[doc = " Emit the JSON Schema of one interface definition"]
#[doc = " ([`interface::InterfaceDef`])."]
#[must_use]
pub fn interface_def_schema() -> Schema {
    schema_for!(interface::InterfaceDef)
}

#[doc = " Emit the JSON Schema of one object type extension"]
#[doc = " ([`extension::ObjectTypeExtension`])."]
#[must_use]
pub fn object_type_extension_schema() -> Schema {
    schema_for!(extension::ObjectTypeExtension)
}
