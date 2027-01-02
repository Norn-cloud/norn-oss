use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::entity_v2::link::LinkId;
use crate::entity_v2::object::{ObjectTypeName, PropertyId};
use crate::v2::core::CoreProgram;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DerivedAggregateOp {
    Count {},
    Sum {
        field: PropertyId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        negate_when: Option<CoreProgram>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DerivedAggregate {
    pub parent: ObjectTypeName,
    pub property: PropertyId,
    pub from: ObjectTypeName,
    pub via: LinkId,
    pub op: DerivedAggregateOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<CoreProgram>,
}
