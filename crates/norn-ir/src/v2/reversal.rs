use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::entity_v2::link::LinkId;
use crate::entity_v2::object::{ObjectTypeName, PropertyId};

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ReversalOrder {
    #[default]
    Any,
    LatestFirst,
}

impl ReversalOrder {
    #[must_use]
    pub const fn is_any(&self) -> bool {
        matches!(self, Self::Any)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReversalChainSpec {
    pub parent: ObjectTypeName,
    pub parent_link: LinkId,
    pub previous_link: LinkId,
    pub latest_link: LinkId,
    pub revision_property: PropertyId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReversalSpec {
    pub event: ObjectTypeName,
    pub link: LinkId,
    pub reversed_property: PropertyId,
    pub is_reversal_property: PropertyId,
    #[serde(default, skip_serializing_if = "ReversalOrder::is_any")]
    pub order: ReversalOrder,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<ReversalChainSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionReversal {
    pub target: String,
    pub produced: String,
}
