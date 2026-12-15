//! EntityIR v2 vocabulary (extended by 2026-09-25 §2).
//!
//! An `entity` artifact carries one EntityIR v2 definition: an
//! [`object::ObjectTypeDef`] ([`crate::EntityRootV2`]), an
//! [`interface::InterfaceDef`], an [`extension::ObjectTypeExtension`], or a
//! catalog of [`property::PropertyTypeDef`]s; the v1 map-backed form
//! ([`crate::EntityRootV1`]) keeps its wire bytes and hashes, and
//! lowers it into these types. Validation of these types lives in
//! `norn-checker`.
//!
//! - [`property`]: shared property types.
//! - [`object`]: object types, properties, identity (single/composite keys
//!   and identity rules), defaults, and computed properties;
//!   single inheritance and implemented interfaces.
//! - [`interface`], [`status`], [`extension`]: interfaces, resource status,
//!   and tenant/package extensions under an extension namespace.
//! - [`link`], [`invariant`]: links with both-end cardinality, inverse roles,
//!   and link properties; required links on interfaces; extension links; and
//!   declared invariants.
//! - [`lifecycle`]: declared lifecycles, the allowed transitions of an
//!   `enum` status property.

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

/// `entityVersion` of an EntityIR v2 `entity` payload.
pub const ENTITY_IR_V2_VERSION: &str = "2.0";

/// The EntityIR v2 definition members of an `entity` payload; a v2 payload
/// carries exactly one of them.
pub const ENTITY_IR_V2_DEFINITION_MEMBERS: [&str; 5] = [
    "objectType",
    "interface",
    "objectTypeExtension",
    "propertyTypes",
    "markings",
];

/// The only `entityVersion` literal: EntityIR v2 ([`ENTITY_IR_V2_VERSION`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub enum EntityIrVersion {
    #[default]
    #[serde(rename = "2.0")]
    V2_0,
}

/// Who may mutate objects of an entity type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum EntityMutationAuthority {
    /// Ordinary generic actions (the default when omitted).
    GenericAction {},
    /// Only commands of one hard-invariant domain engine.
    DomainEngine { domain: EntityAuthorityDomain },
}

/// A hard-invariant domain that may own an entity type's mutations.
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

/// Typed payload of an EntityIR v2 `entity` artifact (one of the five v2 forms).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum EntityRoot {
    /// v2: one object type.
    V2(EntityRootV2),
    /// v2: one interface.
    V2Interface(EntityInterfaceRootV2),
    /// v2: one extension of an object type another layer owns.
    V2Extension(EntityExtensionRootV2),
    /// v2: a catalog of shared property types.
    V2PropertyTypes(PropertyTypeCatalogRootV2),
    /// v2: a catalog of data markings.
    V2Markings(MarkingCatalogRootV2),
}

impl EntityRoot {
    /// The object kind the artifact defines (`objectType.name`), or `None` for
    /// non-object-type EntityIR v2 forms.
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

    /// The declared mutation authority, if any (only an object type has one).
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
    /// EntityIR v2 payload of an `entity` artifact: one object type.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct EntityRootV2 {
        /// The form selector; always [`ENTITY_IR_V2_VERSION`].
        pub entity_version: EntityIrVersion,
        /// The object type.
        pub object_type: object::ObjectTypeDef,
        /// Who may mutate objects of this type. Omitted: generic actions.
        opt pub mutation_authority: EntityMutationAuthority,
        /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
        opt pub extensions: JsonObject,
    }

    /// EntityIR v2 payload of an `entity` artifact that carries one interface.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct EntityInterfaceRootV2 {
        /// The form selector; always [`ENTITY_IR_V2_VERSION`].
        pub entity_version: EntityIrVersion,
        /// The interface.
        pub interface: interface::InterfaceDef,
        /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
        opt pub extensions: JsonObject,
    }

    /// EntityIR v2 payload of an `entity` artifact that carries one extension of
    /// an object type another layer owns.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct EntityExtensionRootV2 {
        /// The form selector; always [`ENTITY_IR_V2_VERSION`].
        pub entity_version: EntityIrVersion,
        /// The extension.
        pub object_type_extension: extension::ObjectTypeExtension,
        /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
        opt pub extensions: JsonObject,
    }

    /// EntityIR v2 payload of an `entity` artifact that carries a catalog of
    /// shared property types.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct PropertyTypeCatalogRootV2 {
        /// The form selector; always [`ENTITY_IR_V2_VERSION`].
        pub entity_version: EntityIrVersion,
        /// The shared property types, in presentation order.
        pub property_types: Vec<property::PropertyTypeDef>,
        /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
        opt pub extensions: JsonObject,
    }

    /// EntityIR v2 payload of an `entity` artifact that carries data marking
    /// definitions.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MarkingCatalogRootV2 {
        /// The form selector; always [`ENTITY_IR_V2_VERSION`].
        pub entity_version: EntityIrVersion,
        /// The marking definitions, in presentation order.
        pub markings: Vec<MarkingIr>,
        /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
        opt pub extensions: JsonObject,
    }
}

/// Emit the JSON Schema of one shared property type definition
/// ([`property::PropertyTypeDef`]).
#[must_use]
pub fn property_type_def_schema() -> Schema {
    schema_for!(property::PropertyTypeDef)
}

/// Emit the JSON Schema of one object type definition
/// ([`object::ObjectTypeDef`]).
#[must_use]
pub fn object_type_def_schema() -> Schema {
    schema_for!(object::ObjectTypeDef)
}

/// Emit the JSON Schema of one interface definition
/// ([`interface::InterfaceDef`]).
#[must_use]
pub fn interface_def_schema() -> Schema {
    schema_for!(interface::InterfaceDef)
}

/// Emit the JSON Schema of one object type extension
/// ([`extension::ObjectTypeExtension`]).
#[must_use]
pub fn object_type_extension_schema() -> Schema {
    schema_for!(extension::ObjectTypeExtension)
}
