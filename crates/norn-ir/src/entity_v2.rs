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

use schemars::{Schema, schema_for};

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
