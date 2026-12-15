use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::link::Link;
use super::object::{ObjectTypeName, Property};

/// Grammar of an [`ExtensionNamespace`] (published as the schema `pattern`;
/// `norn-checker` enforces it): one lower-case alphanumeric segment, without
/// `_`, so `ns__name` splits unambiguously at its first `__`.
pub const EXTENSION_NAMESPACE_PATTERN: &str = r"^[a-z][a-z0-9]*$";

/// Separator between an extension namespace and a member name
/// (`acme__loyalty_tier`).
pub const EXTENSION_MEMBER_SEPARATOR: &str = "__";

/// The namespace a tenant (or a package) adds members under (`acme`).
/// Allocated by the registry; unique per tenant.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ExtensionNamespace(#[schemars(regex(pattern = EXTENSION_NAMESPACE_PATTERN))] pub String);

impl ExtensionNamespace {
    /// The namespace as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

crate::members::ir_types! {
    /// Members one layer adds to an object type it does not own.
    ///
    /// The members apply to the target and every subtype of it. An extension
    /// cannot remove, rename, or change a member of the target, and cannot add a
    /// key or an invariant: identity and invariants belong to the type's owner.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ObjectTypeExtension {
        /// The namespace every added member id is prefixed with.
        pub namespace: ExtensionNamespace,
        /// The extended object type.
        pub target: ObjectTypeName,
        opt pub description: String,
        /// Added properties; each id is `<namespace>__<name>`. Omitted when
        /// empty.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub properties: Vec<Property>,
        /// Added links; each id, and each inverse role, is
        /// `<namespace>__<name>`. Omitted when empty.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub links: Vec<Link>,
    }
}
