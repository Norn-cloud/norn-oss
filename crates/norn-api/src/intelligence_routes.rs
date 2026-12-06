//! HTTP wire contracts and authorization for `POST /v1/intelligence/{compiler}`.

use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::authz::read_denied;
use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

/// Path prefix of the intelligence compiler routes.
pub const INTELLIGENCE_PREFIX: &str = "/v1/intelligence/";

/// Supported deterministic ontology intelligence compilers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum IntelligenceCompiler {
    /// Model-to-MILP resource allocation compiler.
    Optimize,
    /// Two-level hierarchical LP/MILP coordination with dual shadow prices and minimum band relaxation.
    Hierarchical,
    /// Bounded lifecycle survival analysis compiler.
    Survival,
    /// Exact expected-vs-actual ledger reconciliation compiler.
    Reconcile,
    /// Two-stage stochastic recourse MILP compiler.
    Stochastic,
    /// Deterministic fork-world discrete-event queue digital twin.
    DigitalTwin,
    /// OCEL 2.0 process mining and lifecycle bottleneck compiler.
    Ocel,
    /// Benford, structuring, and robust-residual anomaly screening compiler.
    Anomaly,
    /// Causal blast-radius, articulation-point, and cycle compiler.
    BlastRadius,
    /// Bitemporal Difference-in-Differences causal inference compiler.
    Causal,
    /// Full-population segregation-of-duties, approval, and deadline compliance compiler.
    Compliance,
    /// Exact price, volume, and mix variance attribution compiler.
    Variance,
}

impl IntelligenceCompiler {
    /// Parse a URL path segment into a typed intelligence compiler selector.
    #[must_use]
    pub fn parse(segment: &str) -> Option<Self> {
        match segment {
            "optimize" => Some(Self::Optimize),
            "hierarchical" => Some(Self::Hierarchical),
            "survival" => Some(Self::Survival),
            "reconcile" => Some(Self::Reconcile),
            "stochastic" => Some(Self::Stochastic),
            "digital_twin" => Some(Self::DigitalTwin),
            "ocel" => Some(Self::Ocel),
            "anomaly" => Some(Self::Anomaly),
            "blast_radius" => Some(Self::BlastRadius),
            "causal" => Some(Self::Causal),
            "compliance" => Some(Self::Compliance),
            "variance" => Some(Self::Variance),
            _ => None,
        }
    }

    /// Stable canonical `snake_case` compiler identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Optimize => "optimize",
            Self::Hierarchical => "hierarchical",
            Self::Survival => "survival",
            Self::Reconcile => "reconcile",
            Self::Stochastic => "stochastic",
            Self::DigitalTwin => "digital_twin",
            Self::Ocel => "ocel",
            Self::Anomaly => "anomaly",
            Self::BlastRadius => "blast_radius",
            Self::Causal => "causal",
            Self::Compliance => "compliance",
            Self::Variance => "variance",
        }
    }
}

/// Optional explicit snapshot metadata for an intelligence compiler request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IntelligenceSnapshot {
    /// Ledger sequence pinned by the snapshot.
    pub sequence: u64,
    /// Lowercase hex SHA-256 commitment of the active definitions.
    #[serde(alias = "definition_sha256")]
    pub definition_sha256: String,
}

/// Request body for `POST /v1/intelligence/{compiler}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IntelligenceRequest {
    /// Optional snapshot provenance override; defaults to the cell's active ledger head and definitions digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<IntelligenceSnapshot>,
    /// Compiler-specific typed input payload.
    pub input: serde_json::Value,
}

/// Canonical receipt response returned by `POST /v1/intelligence/{compiler}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornIntelligenceResponse {
    /// Stable wire contract format identifier (`norn.intelligence/1`).
    pub format: String,
    /// Executed compiler identifier.
    pub compiler: String,
    /// Snapshot provenance pinned by the receipt.
    pub snapshot: IntelligenceSnapshot,
    /// Domain-separated SHA-256 commitment to the canonical compiler input.
    pub input_sha256: String,
    /// Domain-separated SHA-256 commitment to the canonical receipt.
    pub receipt_sha256: String,
    /// Deterministic compiler evidence document.
    pub evidence: serde_json::Value,
}

/// Authorize a scoped read caller before inspecting or running an intelligence compiler body.
pub fn authorize_intelligence<'h, E: SqlEngine>(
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

/// `OpenAPI` contract for `POST /v1/intelligence/{compiler}`.
#[utoipa::path(
    post,
    path = "/v1/intelligence/{compiler}",
    operation_id = "run_intelligence_compiler",
    params(
        ("compiler" = IntelligenceCompiler, Path, description = "Deterministic ontology intelligence compiler to execute."),
        ScopeQuery
    ),
    request_body = IntelligenceRequest,
    responses(
        (status = 200, description = "Canonical intelligence receipt with SHA-256 input and receipt commitments.", body = NornIntelligenceResponse),
        (status = 400, description = "Unknown compiler or invalid compiler input.", body = Refusal),
        (status = 403, description = "Scope or read authority denied.", body = Refusal),
        (status = 413, description = "Request body exceeded the host compute size limit.", body = Refusal),
        (status = 422, description = "Compiler solver or arithmetic precondition failed.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal)
    )
)]
#[must_use]
pub const fn run_intelligence_compiler_contract() -> &'static str {
    INTELLIGENCE_PREFIX
}
