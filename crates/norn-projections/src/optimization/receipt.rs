//! Governed, canonical [`OptimizationReceipt`] with deterministic SHA-256
//! commitments, optimality gap, feasibility residual certificates, asymmetric
//! decision economics, and CVaR tail-risk certificates (#19).
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::BTreeMap;

use norn_ir::JsonValue;
use norn_ir::canonical::{canonical_json_of, domain_hash_hex};

use super::PriorityTier;
use super::cvar::CvarCertificate;
use super::economics::DecisionEconomicsPolicy;
use super::solver::{
    LexicographicOutcome, LexicographicProblem, LinearProgram, MilpProblem, SolveError,
    SolveOutcome, SolveStatus,
};
use crate::common::{canonical_value, json_array, json_object, json_string};

/// Embedded solver engine identifier stamped on every [`OptimizationReceipt`].
pub const SOLVER_VERSION: &str = "norn-microlp/0.9.0";

const RECEIPT_HASH_DOMAIN: &[u8] = b"norn.optimization-receipt.v1\0";

/// Per-tier audit record embedded in an [`OptimizationReceipt`].
#[derive(Debug, Clone, PartialEq)]
pub struct LexicographicStageReceipt {
    /// Priority tier executed in this stage.
    pub tier: PriorityTier,
    /// Stage label.
    pub label: String,
    /// Certified solve status for this tier.
    pub status: SolveStatus,
    /// Certified optimal objective value when optimal.
    pub objective_value: Option<f64>,
    /// Tolerance locked when proceeding to strictly lower priority tiers.
    pub locked_tolerance: f64,
    /// Simplex pivots consumed by this stage.
    pub simplex_iterations: usize,
    /// Branch-and-Bound nodes explored by this stage.
    pub bnb_nodes_explored: usize,
}

impl LexicographicStageReceipt {
    /// Serialize this stage receipt into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        json_object([
            ("tier", json_string(self.tier.as_str())),
            ("label", json_string(&self.label)),
            ("status", json_string(self.status.as_str())),
            (
                "objectiveValue",
                self.objective_value
                    .map_or(JsonValue::Null, |v| JsonValue::Number(canonical_value(v))),
            ),
            (
                "lockedTolerance",
                JsonValue::Number(canonical_value(self.locked_tolerance)),
            ),
            (
                "simplexIterations",
                json_string(self.simplex_iterations.to_string()),
            ),
            (
                "bnbNodesExplored",
                json_string(self.bnb_nodes_explored.to_string()),
            ),
        ])
    }
}

/// Deterministic, auditable optimization execution receipt.
#[derive(Debug, Clone, PartialEq)]
pub struct OptimizationReceipt {
    /// Lower-case hex SHA-256 commitment of the canonical optimization problem.
    pub problem_sha256: String,
    /// Embedded solver version string.
    pub solver_version: String,
    /// Overall certified solve status.
    pub status: SolveStatus,
    /// Ordered per-tier stage receipts.
    pub stages: Vec<LexicographicStageReceipt>,
    /// Final/primary objective value when optimal.
    pub objective_value: Option<f64>,
    /// Certified decision variable assignments (empty on non-optimal statuses).
    pub solution: BTreeMap<String, f64>,
    /// Certified optimality gap (`Some(0.0)` for proven exact optima).
    pub optimality_gap: Option<f64>,
    /// Maximum constraint or variable-bound residual verified on `solution`.
    pub max_constraint_violation: f64,
    /// Total simplex pivots executed across all stages.
    pub total_simplex_iterations: usize,
    /// Total Branch-and-Bound nodes explored across all stages.
    pub total_bnb_nodes: usize,
    /// Optional asymmetric decision economics policy governing this decision.
    pub economics_policy: Option<DecisionEconomicsPolicy>,
    /// Optional `CVaR` tail-risk verification certificates.
    pub cvar_certificates: Vec<CvarCertificate>,
    /// Lower-case hex SHA-256 commitment over this canonical receipt payload.
    pub receipt_sha256: String,
}

impl OptimizationReceipt {
    /// Build a governed [`OptimizationReceipt`] from a continuous [`LinearProgram`] solve.
    pub fn from_lp_outcome(
        lp: &LinearProgram,
        outcome: &SolveOutcome,
        economics_policy: Option<DecisionEconomicsPolicy>,
        cvar_certificates: Vec<CvarCertificate>,
    ) -> Result<Self, SolveError> {
        let problem_sha256 = lp.problem_sha256()?;
        Self::from_single_stage(
            problem_sha256,
            PriorityTier::OperationalTarget,
            "lp".to_owned(),
            outcome,
            economics_policy,
            cvar_certificates,
        )
    }

    /// Build a governed [`OptimizationReceipt`] from a [`MilpProblem`] solve.
    pub fn from_milp_outcome(
        milp: &MilpProblem,
        outcome: &SolveOutcome,
        economics_policy: Option<DecisionEconomicsPolicy>,
        cvar_certificates: Vec<CvarCertificate>,
    ) -> Result<Self, SolveError> {
        let problem_sha256 = milp.problem_sha256()?;
        Self::from_single_stage(
            problem_sha256,
            PriorityTier::OperationalTarget,
            "milp".to_owned(),
            outcome,
            economics_policy,
            cvar_certificates,
        )
    }

    /// Build a governed [`OptimizationReceipt`] from a [`LexicographicProblem`] solve.
    pub fn from_lexicographic_outcome(
        problem: &LexicographicProblem,
        outcome: &LexicographicOutcome,
        economics_policy: Option<DecisionEconomicsPolicy>,
        cvar_certificates: Vec<CvarCertificate>,
    ) -> Result<Self, SolveError> {
        let problem_sha256 = problem.problem_sha256()?;
        let stages: Vec<LexicographicStageReceipt> = outcome
            .stages
            .iter()
            .map(|s| LexicographicStageReceipt {
                tier: s.tier,
                label: s.label.clone(),
                status: s.status,
                objective_value: s.objective_value.map(canonical_value),
                locked_tolerance: canonical_value(s.locked_tolerance),
                simplex_iterations: s.simplex_iterations,
                bnb_nodes_explored: s.bnb_nodes_explored,
            })
            .collect();
        let final_objective = stages.last().and_then(|s| s.objective_value);
        let optimality_gap = (outcome.status == SolveStatus::Optimal).then_some(0.0);
        Self {
            problem_sha256,
            solver_version: SOLVER_VERSION.to_owned(),
            status: outcome.status,
            stages,
            objective_value: final_objective,
            solution: canonical_solution(&outcome.solution),
            optimality_gap,
            max_constraint_violation: canonical_value(outcome.max_constraint_violation),
            total_simplex_iterations: outcome.total_simplex_iterations,
            total_bnb_nodes: outcome.total_bnb_nodes,
            economics_policy,
            cvar_certificates,
            receipt_sha256: String::new(),
        }
        .seal()
    }

    /// Serialize this receipt (including `receiptSha256`) into canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut payload = self.payload_json_map();
        payload.insert(
            "receiptSha256".to_owned(),
            JsonValue::String(self.receipt_sha256.clone()),
        );
        JsonValue::Object(payload)
    }

    /// Serialize this receipt into Norn1 canonical JSON bytes.
    pub fn to_canonical_json_bytes(&self) -> Result<Vec<u8>, SolveError> {
        canonical_json_of(&self.to_json())
            .map_err(|err| SolveError::Canonicalization(err.to_string()))
    }

    pub(super) fn from_single_stage(
        problem_sha256: String,
        tier: PriorityTier,
        label: String,
        outcome: &SolveOutcome,
        economics_policy: Option<DecisionEconomicsPolicy>,
        cvar_certificates: Vec<CvarCertificate>,
    ) -> Result<Self, SolveError> {
        let objective_value = outcome.objective_value.map(canonical_value);
        Self {
            problem_sha256,
            solver_version: SOLVER_VERSION.to_owned(),
            status: outcome.status,
            stages: vec![LexicographicStageReceipt {
                tier,
                label,
                status: outcome.status,
                objective_value,
                locked_tolerance: 0.0,
                simplex_iterations: outcome.simplex_iterations,
                bnb_nodes_explored: outcome.bnb_nodes_explored,
            }],
            objective_value,
            solution: canonical_solution(&outcome.solution),
            optimality_gap: outcome.optimality_gap.map(canonical_value),
            max_constraint_violation: canonical_value(outcome.max_constraint_violation),
            total_simplex_iterations: outcome.simplex_iterations,
            total_bnb_nodes: outcome.bnb_nodes_explored,
            economics_policy,
            cvar_certificates,
            receipt_sha256: String::new(),
        }
        .seal()
    }

    fn seal(mut self) -> Result<Self, SolveError> {
        let payload = JsonValue::Object(self.payload_json_map());
        self.receipt_sha256 = domain_hash_hex(RECEIPT_HASH_DOMAIN, &payload)
            .map_err(|err| SolveError::Canonicalization(err.to_string()))?;
        Ok(self)
    }

    fn payload_json_map(&self) -> BTreeMap<String, JsonValue> {
        let opt_num = |v: Option<f64>| v.map_or(JsonValue::Null, JsonValue::Number);
        [
            ("problemSha256", json_string(&self.problem_sha256)),
            ("solverVersion", json_string(&self.solver_version)),
            ("status", json_string(self.status.as_str())),
            (
                "stages",
                json_array(self.stages.iter().map(LexicographicStageReceipt::to_json)),
            ),
            ("objectiveValue", opt_num(self.objective_value)),
            (
                "solution",
                JsonValue::Object(
                    self.solution
                        .iter()
                        .map(|(k, &v)| (k.clone(), JsonValue::Number(v)))
                        .collect(),
                ),
            ),
            ("optimalityGap", opt_num(self.optimality_gap)),
            (
                "maxConstraintViolation",
                JsonValue::Number(self.max_constraint_violation),
            ),
            (
                "totalSimplexIterations",
                json_string(self.total_simplex_iterations.to_string()),
            ),
            (
                "totalBnbNodes",
                json_string(self.total_bnb_nodes.to_string()),
            ),
            (
                "economicsPolicy",
                self.economics_policy
                    .as_ref()
                    .map_or(JsonValue::Null, DecisionEconomicsPolicy::to_json),
            ),
            (
                "cvarCertificates",
                json_array(self.cvar_certificates.iter().map(CvarCertificate::to_json)),
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect()
    }
}

fn canonical_solution(solution: &BTreeMap<String, f64>) -> BTreeMap<String, f64> {
    solution
        .iter()
        .map(|(k, &v)| (k.clone(), canonical_value(v)))
        .collect()
}
