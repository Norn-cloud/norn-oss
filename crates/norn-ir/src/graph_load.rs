//! Graph load request, batch plan, and budget IR structures.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Diagnostic, ScopeRef};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphTraversalDirection {
    Outbound,
    Inbound,
    Either,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GraphRelationShape {
    pub relation_kind: String,
    pub direction: GraphTraversalDirection,
    pub target_object_kind: String,
    pub fields: Vec<String>,
    pub include_relation_metadata: Option<bool>,
    pub limit: u32,
    #[serde(default)]
    pub relations: Vec<GraphRelationShape>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GraphReadShape {
    pub root_object_kind: String,
    pub root_ids: Vec<String>,
    pub fields: Vec<String>,
    pub relations: Vec<GraphRelationShape>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GraphQueryBudget {
    pub max_depth: u32,
    pub max_root_objects: u32,
    pub max_relation_shapes: u32,
    pub max_relation_batches: u32,
    pub max_rows: u64,
    pub allow_higher_risk_policy: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GraphLoadRequest {
    pub request_id: String,
    pub correlation_id: String,
    pub scope: ScopeRef,
    pub scope_required: Vec<String>,
    pub shape: GraphReadShape,
    pub budget: GraphQueryBudget,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RelationBatchPlan {
    pub batch_id: String,
    pub relation_kind: String,
    pub direction: GraphTraversalDirection,
    pub source_object_kind: String,
    pub target_object_kind: String,
    pub depth: u32,
    pub limit: u32,
    pub source_identity_keys: Vec<String>,
    pub scope_pushdown: ScopeRef,
    pub include_relation_metadata: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GraphLoadEvidence {
    pub correlation_id: String,
    pub depth: u32,
    pub relation_shape_count: u32,
    pub relation_batch_count: u32,
    pub estimated_rows: u64,
    pub budget: GraphQueryBudget,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GraphLoadPlan {
    pub request_id: String,
    pub correlation_id: String,
    pub root_identity_keys: Vec<String>,
    pub relation_batches: Vec<RelationBatchPlan>,
    pub evidence: GraphLoadEvidence,
    pub diagnostics: Vec<Diagnostic>,
    pub can_execute: bool,
}
