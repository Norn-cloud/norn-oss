//! HTTP wire contracts and authorization for `POST /v1/entities:resolve`.

use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::authz::read_denied;
use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

/// HTTP path of the entity resolution route.
pub const ENTITIES_RESOLVE_PATH: &str = "/v1/entities:resolve";

/// One source record submitted to `POST /v1/entities:resolve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntityResolveRecord {
    /// Stable unique record identifier.
    pub id: String,
    /// Deterministic attribute map (`field_name -> raw_value`).
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

/// Blocking rule pairing a record field with a blocking key strategy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntityBlockingRule {
    /// Field name read from each record.
    pub field: String,
    /// Blocking strategy (`exact`, `prefix`, `phonetic`, or `token_prefix`).
    pub strategy: String,
    /// Prefix length for `prefix` or `token_prefix` (defaults to `4`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_chars: Option<usize>,
}

/// Field comparison rule for Fellegi-Sunter EM fitting and pair scoring.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntityComparisonRule {
    /// Field name read from each record.
    pub field: String,
    /// Comparator kind (`exact`, `jaro_winkler`, `levenshtein`, `token_jaccard`, or `numeric_tolerance`).
    pub comparator: String,
    /// Similarity threshold or numeric tolerance (defaults to `0.85` for fuzzy comparators or `0.0` for exact/numeric).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
}

/// Request body for `POST /v1/entities:resolve`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntityResolveRequest {
    /// Source records to block, score, and cluster.
    #[serde(default)]
    pub records: Vec<EntityResolveRecord>,
    /// Optional blocking rules; when empty all pairwise record combinations are scored.
    #[serde(default, alias = "blocking_rules")]
    pub blocking_rules: Vec<EntityBlockingRule>,
    /// Field comparison rules used for Fellegi-Sunter EM fitting and scoring.
    #[serde(default, alias = "comparison_rules")]
    pub comparison_rules: Vec<EntityComparisonRule>,
    /// Optional Fellegi-Sunter EM configuration and match-probability floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
    /// Optional deterministic VP-Tree vector ANN query (`entries`, `query`, `k`, `metric`, `quantization`, `maxVisits`).
    #[serde(
        default,
        alias = "vector_search",
        skip_serializing_if = "Option::is_none"
    )]
    pub vector_search: Option<serde_json::Value>,
}

/// Canonical response returned by `POST /v1/entities:resolve`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornEntityResolveResponse {
    /// Stable wire contract format identifier (`norn.entity_resolution/1`).
    pub format: String,
    /// Deterministic candidate blocks built from the blocking rules.
    pub blocks: Vec<serde_json::Value>,
    /// Fitted Fellegi-Sunter model summary when record comparison ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<serde_json::Value>,
    /// Auditable match proposals (`SuggestedNotAdmitted`) with SHA-256 digests.
    pub proposals: Vec<serde_json::Value>,
    /// Union-Find proposed clusters derived from accepted proposals.
    pub clusters: Vec<serde_json::Value>,
    /// Optional VP-Tree vector ANN search hits when `vectorSearch` was provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector_hits: Option<Vec<serde_json::Value>>,
}

/// Authorize a scoped read caller before inspecting or running entity resolution.
pub fn authorize_resolve<'h, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
) -> Result<std::sync::RwLockReadGuard<'h, ()>, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    crate::routes::admit_definition_read(
        host,
        scope.org_id.as_deref(),
        scope.environment_id.as_deref(),
        Some(actor),
    )
}

/// `OpenAPI` contract for `POST /v1/entities:resolve`.
#[utoipa::path(
    post,
    path = "/v1/entities:resolve",
    operation_id = "resolve_entities",
    params(ScopeQuery),
    request_body = EntityResolveRequest,
    responses(
        (status = 200, description = "Deterministic Fellegi-Sunter match proposals, clusters, and optional vector ANN hits.", body = NornEntityResolveResponse),
        (status = 400, description = "Invalid records, blocking rules, comparison rules, or vector query.", body = Refusal),
        (status = 403, description = "Scope or read authority denied.", body = Refusal),
        (status = 413, description = "Request body exceeded the host compute size limit.", body = Refusal),
        (status = 422, description = "Entity resolution precondition failed.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal)
    )
)]
#[must_use]
pub const fn resolve_entities_contract() -> &'static str {
    ENTITIES_RESOLVE_PATH
}
