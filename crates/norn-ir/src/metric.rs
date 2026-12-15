//! Minimal dimension-path type referenced by `entity_v2::property`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{LinkId, PropertyId};

/// Property traversal path naming a dynamic currency or unit source.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DimensionPath {
    /// Forward or inverse roles, in traversal order; empty means the root object.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<LinkId>,
    /// The terminal property.
    pub property: PropertyId,
}
