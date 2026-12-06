//! HTTP wire contracts and authorization for `POST /v1/science/{op}`.

use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::authz::read_denied;
use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

/// Path prefix of the Ring-0 data science, lifecycle, and lineage routes.
pub const SCIENCE_PREFIX: &str = "/v1/science/";

/// Supported Ring-0 data science, lifecycle, and lineage operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScienceOp {
    /// Bitemporal rolling-origin forecasting tournament and optional hierarchical `MinT` reconciliation.
    Forecast,
    /// Kaplan-Meier and Weibull survival analysis with right/interval censoring.
    Survival,
    /// Finite-sample split conformal calibration and adaptive conformal inference.
    Conformal,
    /// Page-Hinkley changepoint detection and standardized residual anomaly screening.
    Drift,
    /// Fail-closed statistical study audit (leakage, censoring, n/p, VIF, colliders, SRM).
    Audit,
    /// Mermaid state-diagram projection over declared entity lifecycles.
    Lifecycle,
    /// Causal fact-lineage explanation and business/technical two-view projection.
    Lineage,
}

impl ScienceOp {
    /// Parse a URL path segment into a typed science operation.
    #[must_use]
    pub fn parse(segment: &str) -> Option<Self> {
        match segment {
            "forecast" => Some(Self::Forecast),
            "survival" => Some(Self::Survival),
            "conformal" => Some(Self::Conformal),
            "drift" => Some(Self::Drift),
            "audit" => Some(Self::Audit),
            "lifecycle" => Some(Self::Lifecycle),
            "lineage" => Some(Self::Lineage),
            _ => None,
        }
    }

    /// Stable canonical `snake_case` operation identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Forecast => "forecast",
            Self::Survival => "survival",
            Self::Conformal => "conformal",
            Self::Drift => "drift",
            Self::Audit => "audit",
            Self::Lifecycle => "lifecycle",
            Self::Lineage => "lineage",
        }
    }
}

/// Request body for `POST /v1/science/{op}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScienceRequest {
    /// Operation-specific typed input payload.
    pub input: serde_json::Value,
}

/// Canonical response returned by `POST /v1/science/{op}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornScienceResponse {
    /// Stable wire contract format identifier (`norn.science/1`).
    pub format: String,
    /// Executed operation identifier.
    pub op: String,
    /// Deterministic operation result payload.
    pub result: serde_json::Value,
}

/// Authorize a scoped read caller before inspecting or running a science body.
pub fn authorize_science<'h, E: SqlEngine>(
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

/// `OpenAPI` contract for `POST /v1/science/{op}`.
#[utoipa::path(
    post,
    path = "/v1/science/{op}",
    operation_id = "run_science_op",
    params(
        ("op" = ScienceOp, Path, description = "Ring-0 data science, lifecycle, or lineage operation to execute."),
        ScopeQuery
    ),
    request_body = ScienceRequest,
    responses(
        (status = 200, description = "Deterministic Ring-0 science, lifecycle, or lineage projection result.", body = NornScienceResponse),
        (status = 400, description = "Unknown operation or invalid operation input.", body = Refusal),
        (status = 403, description = "Scope or read authority denied.", body = Refusal),
        (status = 413, description = "Request body exceeded the host compute size limit.", body = Refusal),
        (status = 422, description = "Statistical precondition or audit check refused the input.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal)
    )
)]
#[must_use]
pub const fn run_science_op_contract() -> &'static str {
    SCIENCE_PREFIX
}
