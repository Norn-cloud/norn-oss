//! Governed HTTP service for `POST /v1/optimize`: Ring-0 LP, MILP,
//! lexicographic multi-tier, `CVaR` tail-risk, and asymmetric decision-economics
//! execution returning canonical receipts or structured refusals.

mod session;
mod solver;

use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::authz::read_denied;
use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

/// HTTP path of the optimization route.
pub const OPTIMIZE_PATH: &str = "/v1/optimize";

/// Hard upper bound on simplex pivots per HTTP solve request.
pub const MAX_HTTP_SIMPLEX_ITERATIONS: usize = 50_000;
/// Hard upper bound on Branch-and-Bound nodes per HTTP solve request.
pub const MAX_HTTP_BNB_NODES: usize = 10_000;
/// Hard upper bound on declared decision variables per HTTP solve request.
pub const MAX_HTTP_VARIABLES: usize = 256;
/// Hard upper bound on declared linear constraints per HTTP solve request.
pub const MAX_HTTP_CONSTRAINTS: usize = 512;
/// Hard upper bound on lexicographic stages per HTTP solve request.
pub const MAX_HTTP_STAGES: usize = 16;
/// Hard upper bound on `CVaR` constraints per HTTP solve request.
pub const MAX_HTTP_CVAR_CONSTRAINTS: usize = 16;
/// Hard upper bound on total scenarios across all `CVaR` constraints.
pub const MAX_HTTP_TOTAL_SCENARIOS: usize = 256;

/// Variable bound: either a finite number or a symbolic infinity string
/// (`"inf"`, `"+inf"`, `"-inf"`, `"infinity"`, `"-infinity"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum OptimizeBound {
    /// Finite numeric bound.
    Number(f64),
    /// Symbolic infinity bound.
    Text(String),
}

impl OptimizeBound {
    pub(super) fn to_f64(&self, label: &str) -> Result<f64, String> {
        match self {
            Self::Number(value) if value.is_nan() => Err(format!("{label} must not be NaN")),
            Self::Number(value) => Ok(*value),
            Self::Text(text) => match text.trim().to_ascii_lowercase().as_str() {
                "inf" | "+inf" | "infinity" | "+infinity" => Ok(f64::INFINITY),
                "-inf" | "-infinity" => Ok(f64::NEG_INFINITY),
                other => Err(format!("invalid bound `{other}` for {label}")),
            },
        }
    }
}

/// One decision variable in an optimization request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeVariable {
    /// Unique variable identifier.
    pub name: String,
    /// Integrality kind: `"continuous"` (default), `"integer"`, or `"binary"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Lower bound (defaults to `0.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower: Option<OptimizeBound>,
    /// Upper bound (defaults to `1.0` for binary variables, `"inf"` otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper: Option<OptimizeBound>,
}

/// One linear constraint `sum_j(terms[j] * x_j) <sense> rhs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeConstraint {
    /// Constraint name.
    pub name: String,
    /// Comparison sense: `"le"` (`"<="`), `"ge"` (`">="`), or `"eq"` (`"="`).
    pub sense: String,
    /// Right-hand side constant.
    pub rhs: f64,
    /// Linear coefficients keyed by variable name.
    #[serde(default)]
    pub terms: BTreeMap<String, f64>,
}

/// Linear objective expression `sense(constant + sum_j(terms[j] * x_j))`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeObjective {
    /// Optimization direction: `"minimize"` (`"min"`) or `"maximize"` (`"max"`).
    pub sense: String,
    /// Linear coefficients keyed by variable name.
    #[serde(default)]
    pub terms: BTreeMap<String, f64>,
    /// Optional additive constant (defaults to `0.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constant: Option<f64>,
}

/// One preemptive priority stage in a lexicographic or single-objective problem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeStage {
    /// Priority tier (`constitutional_hard`, `safety_harm_floor`, `legal_normative`,
    /// `strategic_mission`, `operational_target`).
    pub tier: String,
    /// Stage label.
    pub label: String,
    /// Direction when flattened at the stage level (`OPT.*` builder wire shape).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sense: Option<String>,
    /// Additive constant when flattened at the stage level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constant: Option<f64>,
    /// Linear coefficients when flattened at the stage level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<BTreeMap<String, f64>>,
    /// Nested objective specification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<OptimizeObjective>,
    /// Relaxation tolerance for compensable tiers (`0.0` required for hard tiers).
    #[serde(
        default,
        alias = "epsilon_tolerance",
        skip_serializing_if = "Option::is_none"
    )]
    pub epsilon_tolerance: Option<f64>,
}

/// One calibrated discrete scenario draw for a `CVaR` tail-risk constraint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeScenarioDraw {
    /// Stable scenario identifier.
    #[serde(alias = "scenario_id")]
    pub scenario_id: String,
    /// Strictly positive scenario probability (all scenarios sum to `1.0`).
    pub probability: f64,
    /// Linear loss coefficients over decision variables.
    #[serde(default)]
    pub coefficients: BTreeMap<String, f64>,
    /// Linear offset subtracted from `coefficients^T x`.
    pub rhs: f64,
}

/// Rockafellar-Uryasev linear `CVaR` upper-bound constraint over discrete scenarios.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeCvarConstraint {
    /// Unique constraint name.
    pub name: String,
    /// Confidence level in basis points (`1..=9999`, e.g., `9500` for 95% `CVaR`).
    #[serde(alias = "alpha_bps")]
    pub alpha_bps: u16,
    /// Upper bound on tail expected loss.
    #[serde(alias = "max_tail_loss")]
    pub max_tail_loss: f64,
    /// Calibrated discrete scenarios.
    pub scenarios: Vec<OptimizeScenarioDraw>,
}

/// Non-compensatory lexicographic safety floor overriding expected-cost optima.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeSafetyFloor {
    /// Hard non-compensatory tier (`constitutional_hard` or `safety_harm_floor`).
    pub tier: String,
    /// Enforced probability threshold or service-level quantile strictly within `(0, 1)`.
    #[serde(alias = "enforced_value")]
    pub enforced_value: f64,
    /// Auditable rationale or governing law identifier.
    pub rationale: String,
}

/// Asymmetric decision-economics specification (Bayes threshold, Newsvendor
/// quantile, or non-compensatory safety floor). Accepts both raw cost inputs
/// and derived `OPT.decisionEconomics` wire documents; values are always
/// re-derived fail-closed server-side.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeDecisionEconomics {
    /// Stable identifier of the governed decision.
    #[serde(default, alias = "decision_id")]
    pub decision_id: String,
    /// Optional derived policy kind from `OPT.decisionEconomics`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Cost of a false positive (`C_FP > 0`) for binary Bayes thresholds.
    #[serde(
        default,
        alias = "false_positive_cost",
        skip_serializing_if = "Option::is_none"
    )]
    pub false_positive_cost: Option<f64>,
    /// Cost of a false negative (`C_FN > 0`) for binary Bayes thresholds.
    #[serde(
        default,
        alias = "false_negative_cost",
        skip_serializing_if = "Option::is_none"
    )]
    pub false_negative_cost: Option<f64>,
    /// Optional derived Bayes threshold from `OPT.decisionEconomics`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    /// Underage / stockout cost (`C_u > 0`) for Newsvendor sizing.
    #[serde(
        default,
        alias = "underage_cost",
        skip_serializing_if = "Option::is_none"
    )]
    pub underage_cost: Option<f64>,
    /// Overage / excess holding cost (`C_o > 0`) for Newsvendor sizing.
    #[serde(
        default,
        alias = "overage_cost",
        skip_serializing_if = "Option::is_none"
    )]
    pub overage_cost: Option<f64>,
    /// Optional derived Newsvendor critical fractile from `OPT.decisionEconomics`.
    #[serde(
        default,
        alias = "critical_fractile",
        skip_serializing_if = "Option::is_none"
    )]
    pub critical_fractile: Option<f64>,
    /// Nested non-compensatory safety floor override.
    #[serde(
        default,
        alias = "safety_floor",
        skip_serializing_if = "Option::is_none"
    )]
    pub safety_floor: Option<OptimizeSafetyFloor>,
    /// Flattened safety floor tier from `OPT.decisionEconomics`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// Flattened safety floor enforced value from `OPT.decisionEconomics`.
    #[serde(
        default,
        alias = "enforced_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub enforced_value: Option<f64>,
    /// Optional overridden expected-cost optimum from `OPT.decisionEconomics`.
    #[serde(
        default,
        alias = "overrides_expected_cost_value",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(nullable = true)]
    pub overrides_expected_cost_value: Option<f64>,
    /// Flattened safety floor rationale from `OPT.decisionEconomics`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

/// Bounded solver execution configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeSolverConfig {
    /// Maximum simplex iterations (capped server-side at `50_000`).
    #[serde(
        default,
        alias = "max_simplex_iterations",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_simplex_iterations: Option<usize>,
    /// Maximum Branch-and-Bound nodes (capped server-side at `10_000`).
    #[serde(
        default,
        alias = "max_bnb_nodes",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_bnb_nodes: Option<usize>,
    /// Primal feasibility tolerance.
    #[serde(
        default,
        alias = "feasibility_tolerance",
        skip_serializing_if = "Option::is_none"
    )]
    pub feasibility_tolerance: Option<f64>,
    /// Integrality tolerance.
    #[serde(
        default,
        alias = "integrality_tolerance",
        skip_serializing_if = "Option::is_none"
    )]
    pub integrality_tolerance: Option<f64>,
    /// Optimality tolerance.
    #[serde(
        default,
        alias = "optimality_tolerance",
        skip_serializing_if = "Option::is_none"
    )]
    pub optimality_tolerance: Option<f64>,
}

/// Request body for `POST /v1/optimize`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimizeRequest {
    /// Register a standalone LP or MILP base plan and return its session digest and receipt.
    /// The plan uses variables, constraints and an objective with optional
    /// `objectVariables` and `objectConstraints` maps from object IDs to names.
    /// Session clients submit these fields as raw JSON alongside the ordinary generated SDK contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub base_plan: Option<norn_ir::JsonValue>,
    /// Retained base plan digest from an earlier request in the same scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub base_plan_sha256: Option<String>,
    /// Sparse fork delta with optional rhsOverrides, boundOverrides, weightOverrides,
    /// extraConstraints and maskedObjectIds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub overlay: Option<norn_ir::JsonValue>,
    /// Problem kind: `"lp"`, `"milp"`, `"lexicographic"`, `"lexicographic_milp"`,
    /// or `"economics"` (inferred when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Decision variables.
    #[serde(default)]
    pub variables: Vec<OptimizeVariable>,
    /// Linear constraints.
    #[serde(default)]
    pub constraints: Vec<OptimizeConstraint>,
    /// Primary linear objective (for single-objective problems).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<OptimizeObjective>,
    /// Ordered priority stages (used by `OPT.*` builders and lexicographic problems).
    #[serde(default)]
    pub stages: Vec<OptimizeStage>,
    /// Optional Rockafellar-Uryasev `CVaR` tail-risk constraints.
    #[serde(default, alias = "cvar_constraints")]
    pub cvar_constraints: Vec<OptimizeCvarConstraint>,
    /// Optional asymmetric decision economics specification.
    #[serde(
        default,
        alias = "decision_economics",
        skip_serializing_if = "Option::is_none"
    )]
    pub decision_economics: Option<OptimizeDecisionEconomics>,
    /// Optional bounded solver configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<OptimizeSolverConfig>,
    /// Standalone economics decision identifier.
    #[serde(default, alias = "decision_id")]
    pub decision_id: String,
    /// Standalone economics false-positive cost.
    #[serde(
        default,
        alias = "false_positive_cost",
        skip_serializing_if = "Option::is_none"
    )]
    pub false_positive_cost: Option<f64>,
    /// Standalone economics false-negative cost.
    #[serde(
        default,
        alias = "false_negative_cost",
        skip_serializing_if = "Option::is_none"
    )]
    pub false_negative_cost: Option<f64>,
    /// Standalone derived Bayes threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    /// Standalone economics underage cost.
    #[serde(
        default,
        alias = "underage_cost",
        skip_serializing_if = "Option::is_none"
    )]
    pub underage_cost: Option<f64>,
    /// Standalone economics overage cost.
    #[serde(
        default,
        alias = "overage_cost",
        skip_serializing_if = "Option::is_none"
    )]
    pub overage_cost: Option<f64>,
    /// Standalone derived critical fractile.
    #[serde(
        default,
        alias = "critical_fractile",
        skip_serializing_if = "Option::is_none"
    )]
    pub critical_fractile: Option<f64>,
    /// Standalone nested safety floor override.
    #[serde(
        default,
        alias = "safety_floor",
        skip_serializing_if = "Option::is_none"
    )]
    pub safety_floor: Option<OptimizeSafetyFloor>,
    /// Standalone flattened safety floor tier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// Standalone flattened safety floor enforced value.
    #[serde(
        default,
        alias = "enforced_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub enforced_value: Option<f64>,
    /// Standalone flattened overridden expected-cost value.
    #[serde(
        default,
        alias = "overrides_expected_cost_value",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(nullable = true)]
    pub overrides_expected_cost_value: Option<f64>,
    /// Standalone flattened safety floor rationale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

/// Per-tier stage record inside a [`NornOptimizationResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornOptimizationStageReceipt {
    /// Priority tier executed in this stage.
    pub tier: String,
    /// Stage label.
    pub label: String,
    /// Certified solve status for this stage.
    pub status: String,
    /// Certified optimal objective value when optimal.
    #[schema(required = true, nullable = true)]
    pub objective_value: Option<f64>,
    /// Tolerance locked before solving lower-priority tiers.
    pub locked_tolerance: f64,
    /// Simplex pivots consumed by this stage (encoded as decimal text).
    pub simplex_iterations: String,
    /// Branch-and-Bound nodes explored by this stage (encoded as decimal text).
    pub bnb_nodes_explored: String,
}

/// Derived asymmetric decision economics policy carried in receipts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornDecisionEconomicsPolicy {
    /// Stable identifier of the governed decision.
    pub decision_id: String,
    /// Derived policy kind (`bayes_optimal_threshold`, `newsvendor_quantile`,
    /// or `lexicographic_safety_floor`).
    pub kind: String,
    /// Declared false-positive cost for `bayes_optimal_threshold`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub false_positive_cost: Option<f64>,
    /// Declared false-negative cost for `bayes_optimal_threshold`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub false_negative_cost: Option<f64>,
    /// Derived optimal binary threshold `p*`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    /// Declared underage cost for `newsvendor_quantile`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underage_cost: Option<f64>,
    /// Declared overage cost for `newsvendor_quantile`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overage_cost: Option<f64>,
    /// Derived critical fractile `q*`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_fractile: Option<f64>,
    /// Non-compensatory tier for `lexicographic_safety_floor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// Enforced threshold or service-level quantile for `lexicographic_safety_floor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforced_value: Option<f64>,
    /// Overridden expected-cost optimum, if monetary costs were also declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = true)]
    pub overrides_expected_cost_value: Option<f64>,
    /// Governing law or safety rationale for `lexicographic_safety_floor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

/// Tail-risk verification certificate emitted for each `CVaR` constraint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornCvarCertificate {
    /// Name of the certified `CVaR` constraint.
    pub constraint_name: String,
    /// Confidence level in basis points.
    pub alpha_bps: u16,
    /// Declared upper bound on tail loss.
    pub max_tail_loss: f64,
    /// Exact discrete Value-at-Risk estimate.
    pub var_estimate: f64,
    /// Exact discrete `CVaR` tail expectation.
    pub realized_cvar: f64,
    /// Number of scenarios evaluated (encoded as decimal text).
    pub scenario_count: String,
    /// Maximum realized loss across all scenarios.
    pub worst_scenario_loss: f64,
    /// Whether `realizedCvar <= maxTailLoss + tolerance`.
    pub satisfied: bool,
}

/// Canonical response document returned by `POST /v1/optimize`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornOptimizationResponse {
    /// Certified solve status (`"optimal"`) or `"ok"` for standalone economics.
    pub status: String,
    /// Lower-case hex SHA-256 commitment of the canonical optimization problem.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem_sha256: Option<String>,
    /// Embedded solver version string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solver_version: Option<String>,
    /// Ordered per-tier stage receipts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stages: Option<Vec<NornOptimizationStageReceipt>>,
    /// Primary or final optimal objective value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = true)]
    pub objective_value: Option<f64>,
    /// Certified primal decision variable assignments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solution: Option<BTreeMap<String, f64>>,
    /// Certified optimality gap (`0.0` for proven exact optima).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = true)]
    pub optimality_gap: Option<f64>,
    /// Maximum verified constraint or bound residual.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_constraint_violation: Option<f64>,
    /// Total simplex pivots across all stages (decimal text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_simplex_iterations: Option<String>,
    /// Total Branch-and-Bound nodes across all stages (decimal text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bnb_nodes: Option<String>,
    /// Derived asymmetric decision economics policy, when declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = true)]
    pub economics_policy: Option<NornDecisionEconomicsPolicy>,
    /// Verified `CVaR` tail-risk certificates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cvar_certificates: Option<Vec<NornCvarCertificate>>,
    /// Lower-case hex SHA-256 commitment over the canonical receipt payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_sha256: Option<String>,
    #[serde(skip)]
    #[schema(ignore)]
    pub(super) canonical_json: Option<String>,
}

impl NornOptimizationResponse {
    /// Return the canonical wire document. Session replies envelope the exact
    /// canonical receipt under `receipt` alongside the base digest and optional diff.
    pub fn to_canonical_json(&self) -> Result<String, Refusal> {
        if let Some(cached) = &self.canonical_json {
            return Ok(cached.clone());
        }
        Err(Refusal::host(
            "the canonical optimization receipt is unavailable",
        ))
    }
}

/// Authorize a scoped read caller before inspecting or solving an optimization body.
pub fn authorize_optimize<'h, E: SqlEngine>(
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

/// Execute a governed Ring-0 LP, MILP, lexicographic, `CVaR`, or asymmetric
/// decision-economics request under the caller's scope and read authority.
#[utoipa::path(
    post,
    path = "/v1/optimize",
    operation_id = "run_optimization",
    params(ScopeQuery),
    request_body = OptimizeRequest,
    responses(
        (status = 200, description = "Canonical optimization receipt with a SHA-256 digest, or derived decision-economics policy.", body = NornOptimizationResponse),
        (status = 400, description = "The request was refused as invalid (`request.invalid` or `optimize.problem.invalid`).", body = Refusal),
        (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal),
        (status = 413, description = "The request exceeded HTTP solver problem bounds (`optimize.limits.exceeded`).", body = Refusal),
        (status = 422, description = "The optimization problem was infeasible, unbounded, exhausted its work budget, or refused undeclared asymmetric risk.", body = Refusal),
        (status = 500, description = "The request was refused: host failure.", body = Refusal)
    )
)]
pub fn run_optimization<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &OptimizeRequest,
) -> Result<NornOptimizationResponse, Refusal> {
    let _epoch = authorize_optimize(host, scope, actor)?;
    if request.base_plan.is_some()
        || request.base_plan_sha256.is_some()
        || request.overlay.is_some()
    {
        return session::run(host, request);
    }
    solver::solve_request(request)
}
