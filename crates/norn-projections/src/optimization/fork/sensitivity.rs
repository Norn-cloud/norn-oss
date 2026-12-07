//! Objective execution route policy and Tier-0 compiled linear sensitivity patches.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{
    ConstraintActivity, ConstraintSense, LinearConstraint, MilpProblem, PrimalCertificate,
    SolvedBasePlan, VariableChange, VariableKind, WarmBasis, is_binding, normalize_float, slack,
};

/// Default interactive frame budget in milliseconds before escalating to Tier 2.
pub const DEFAULT_FRAME_BUDGET_MS: f64 = 20.0;
/// Maximum continuous LP variables for Tier-1 exact browser WASM execution.
pub const TIER1_LP_MAX_VARS: usize = 2_000;
/// Maximum continuous LP constraints for Tier-1 exact browser WASM execution.
pub const TIER1_LP_MAX_CONSTRAINTS: usize = 2_000;
/// Maximum continuous LP non-zeros for Tier-1 exact browser WASM execution.
pub const TIER1_LP_MAX_NNZ: usize = 25_000;
/// Maximum integer/binary variables for Tier-1 exact browser WASM MILP execution.
pub const TIER1_MILP_MAX_INTEGER_VARS: usize = 30;
/// Maximum total variables for Tier-1 exact browser WASM MILP execution.
pub const TIER1_MILP_MAX_VARS: usize = 500;
/// Maximum non-zeros for Tier-1 exact browser WASM MILP execution.
pub const TIER1_MILP_MAX_NNZ: usize = 5_000;

const RATE_ZERO_TOL: f64 = 1e-11;
const BASIS_AGREE_TOL: f64 = 1e-5;
const BOUND_SNAP_TOL: f64 = 1e-11;

/// Structural dimensions of a compiled LP/MILP matrix used for route selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProblemStructure {
    /// Number of declared decision variables.
    pub n_vars: usize,
    /// Number of declared linear constraints.
    pub n_constraints: usize,
    /// Number of non-zero constraint matrix entries.
    pub nnz: usize,
    /// Number of discrete (`Integer` or `Binary`) decision variables.
    pub n_integer_vars: usize,
}

impl ProblemStructure {
    /// Measure compiled matrix dimensions directly from a [`MilpProblem`].
    #[must_use]
    pub fn from_problem(problem: &MilpProblem) -> Self {
        let n_vars = problem.variables.len();
        let n_constraints = problem.constraints.len();
        let nnz = problem.constraints.iter().fold(0_usize, |acc, row| {
            acc.saturating_add(row.terms.values().filter(|&&coeff| coeff != 0.0).count())
        });
        let n_integer_vars = problem
            .variables
            .iter()
            .filter(|var| var.kind != VariableKind::Continuous)
            .count();
        Self {
            n_vars,
            n_constraints,
            nnz,
            n_integer_vars,
        }
    }

    /// Return effective dimensions after appending additional overlay constraints.
    #[must_use]
    pub fn with_extra_constraints(self, extra: &[LinearConstraint]) -> Self {
        let extra_nnz = extra.iter().fold(0_usize, |acc, row| {
            acc.saturating_add(row.terms.values().filter(|&&coeff| coeff != 0.0).count())
        });
        Self {
            n_vars: self.n_vars,
            n_constraints: self.n_constraints.saturating_add(extra.len()),
            nnz: self.nnz.saturating_add(extra_nnz),
            n_integer_vars: self.n_integer_vars,
        }
    }
}

/// Deterministic execution tier selected for an interactive optimization edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OptimizationRoutePolicy {
    /// Pure affine evaluation `x_base + M * delta` inside the certified
    /// basis-stability box `[rhs_min, rhs_max]` without invoking a solver.
    Tier0Sensitivity,
    /// Exact in-browser WASM solve within structural and frame-budget limits.
    Tier1WasmExact,
    /// Native server solve (with relaxed preview) when structure or observed
    /// latency exceeds interactive browser bounds.
    Tier2ServerWithRelaxedPreview,
}

impl OptimizationRoutePolicy {
    /// Canonical wire identifier for this route tier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tier0Sensitivity => "tier0_sensitivity",
            Self::Tier1WasmExact => "tier1_wasm_exact",
            Self::Tier2ServerWithRelaxedPreview => "tier2_server_with_relaxed_preview",
        }
    }

    /// Classify matrix dimensions and optional observed solve latency against
    /// `frame_budget_ms` when a Tier-0 sensitivity hit is unavailable.
    #[must_use]
    pub fn classify_structure(
        structure: ProblemStructure,
        last_solve_ms: Option<f64>,
        frame_budget_ms: f64,
    ) -> Self {
        if !frame_budget_ms.is_finite()
            || frame_budget_ms <= 0.0
            || last_solve_ms.is_some_and(|ms| !ms.is_finite() || ms > frame_budget_ms)
        {
            return Self::Tier2ServerWithRelaxedPreview;
        }
        let lp_exact = structure.n_integer_vars == 0
            && structure.n_vars <= TIER1_LP_MAX_VARS
            && structure.n_constraints <= TIER1_LP_MAX_CONSTRAINTS
            && structure.nnz <= TIER1_LP_MAX_NNZ;
        let milp_exact = structure.n_integer_vars <= TIER1_MILP_MAX_INTEGER_VARS
            && structure.n_vars <= TIER1_MILP_MAX_VARS
            && structure.nnz <= TIER1_MILP_MAX_NNZ;
        if lp_exact || milp_exact {
            Self::Tier1WasmExact
        } else {
            Self::Tier2ServerWithRelaxedPreview
        }
    }

    /// Classify an interactive edit given matrix dimensions, whether parameter
    /// deltas stay inside the certified Tier-0 basis-stability box, and optional
    /// observed solve duration against `frame_budget_ms`.
    #[must_use]
    pub fn classify(
        structure: ProblemStructure,
        within_sensitivity_box: bool,
        last_solve_ms: Option<f64>,
        frame_budget_ms: f64,
    ) -> Self {
        if within_sensitivity_box {
            return Self::Tier0Sensitivity;
        }
        Self::classify_structure(structure, last_solve_ms, frame_budget_ms)
    }
}

/// Certified RHS basis-stability box and affine sensitivity column for one row.
#[derive(Debug, Clone, PartialEq)]
pub struct RowSensitivity {
    /// Row index in declared constraint order.
    pub row_index: usize,
    /// Declared constraint name.
    pub row_name: String,
    /// Base right-hand side value `b_i`.
    pub base_rhs: f64,
    /// Lower bound of the certified basis-stability box (`rhs_min <= base_rhs`).
    pub rhs_min: f64,
    /// Upper bound of the certified basis-stability box (`rhs_max >= base_rhs`).
    pub rhs_max: f64,
    /// Exact rate of objective change with respect to `b_i` (`dz / db_i`).
    pub objective_rate: f64,
    /// Sparse column `M[:, i]` of `(variable_index, dx_j / db_i)` slopes.
    pub primal_rates: Vec<(usize, f64)>,
}

impl RowSensitivity {
    /// Whether `new_rhs` stays within the certified `[rhs_min, rhs_max]` box.
    #[must_use]
    #[allow(
        clippy::arithmetic_side_effects,
        reason = "interval containment adds feasibility tolerance to interval endpoints"
    )]
    pub fn within_box(&self, new_rhs: f64, tolerance: f64) -> bool {
        new_rhs.is_finite()
            && new_rhs >= self.rhs_min - tolerance
            && new_rhs <= self.rhs_max + tolerance
    }
}

/// Result of a certified Tier-0 affine sensitivity evaluation `x_base + M * delta`.
#[derive(Debug, Clone, PartialEq)]
pub struct SensitivityEvaluation {
    /// Execution tier (always [`OptimizationRoutePolicy::Tier0Sensitivity`]).
    pub route: OptimizationRoutePolicy,
    /// Certified optimal objective value at the perturbed RHS.
    pub objective_value: f64,
    /// Objective difference (`objective_value - base_objective`).
    pub objective_delta: f64,
    /// Dense variable assignments in declared variable order.
    pub primal: Vec<f64>,
    /// Variables whose canonical assignments changed from the base optimum.
    pub changed_variables: BTreeMap<String, VariableChange>,
    /// Constraints that became binding at the perturbed RHS.
    pub newly_binding_constraints: Vec<String>,
}

impl SensitivityEvaluation {
    /// Materialize the full variable-name-to-value map from the dense primal vector.
    #[must_use]
    pub fn solution_map(&self, patch: &LinearSensitivityPatch) -> BTreeMap<String, f64> {
        patch
            .variable_names
            .iter()
            .zip(&self.primal)
            .map(|(name, &value)| (name.clone(), value))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowBasisState {
    Slack,
    BindingZeroDual,
    BindingWithDual,
}

impl RowBasisState {
    const fn is_base_binding(self) -> bool {
        !matches!(self, Self::Slack)
    }

    const fn requires_equality(self) -> bool {
        matches!(self, Self::BindingWithDual)
    }
}

#[derive(Debug, Clone)]
struct SensitivityRowCheck {
    name: String,
    sense: ConstraintSense,
    base_rhs: f64,
    basis_state: RowBasisState,
    terms: Arc<[(usize, f64)]>,
}

/// Pre-compiled linear sensitivity patch enabling `< 0.05 ms` pure affine
/// evaluation `x_base + M * delta` inside the certified LP basis-stability box.
#[derive(Debug, Clone)]
pub struct LinearSensitivityPatch {
    base_objective: f64,
    variable_names: Vec<String>,
    base_primal: Vec<f64>,
    variable_bounds: Vec<(f64, f64)>,
    variable_fixed_in_basis: Vec<bool>,
    rows: Vec<RowSensitivity>,
    row_lookup: BTreeMap<String, usize>,
    constraints: Vec<SensitivityRowCheck>,
    feasibility_tolerance: f64,
}

impl LinearSensitivityPatch {
    /// Compile a certified sensitivity patch for an optimal continuous LP base.
    pub(super) fn compile(plan: &SolvedBasePlan) -> Option<Self> {
        if plan.kind != "lp" || !matches!(plan.primal_certificate, PrimalCertificate::LinearDual) {
            return None;
        }
        let basis = plan.basis.as_ref()?;
        let base_objective = plan.receipt.objective_value?;
        let n_vars = plan.problem.variables.len();
        if plan.activities.len() != plan.problem.constraints.len()
            || plan.validated.rows.len() != plan.problem.constraints.len()
        {
            return None;
        }
        let opt_tol = plan.config.optimality_tolerance;
        let feas_tol = plan.config.feasibility_tolerance;
        let variable_names: Vec<String> = plan
            .problem
            .variables
            .iter()
            .map(|var| var.name.clone())
            .collect();
        let base_primal: Vec<f64> = plan
            .problem
            .variables
            .iter()
            .map(|var| plan.base.solution.get(&var.name).copied().unwrap_or(0.0))
            .collect();
        let variable_bounds = plan.validated.bounds.clone();
        let variable_fixed_in_basis: Vec<bool> = (0..n_vars)
            .map(|index| {
                plan.reduced_costs
                    .get(index)
                    .copied()
                    .flatten()
                    .is_none_or(|rc| rc.abs() > opt_tol)
            })
            .collect();
        let constraints: Vec<SensitivityRowCheck> = plan
            .problem
            .constraints
            .iter()
            .zip(&plan.validated.rows)
            .zip(&plan.activities)
            .map(|((row, compiled), meta)| {
                let basis_state = if row.sense == ConstraintSense::Eq
                    || meta.shadow_price.is_some_and(|pi| pi.abs() > opt_tol)
                    || (!compiled.terms.is_empty() && meta.shadow_price.is_none())
                {
                    RowBasisState::BindingWithDual
                } else if meta.binding {
                    RowBasisState::BindingZeroDual
                } else {
                    RowBasisState::Slack
                };
                SensitivityRowCheck {
                    name: row.name.clone(),
                    sense: row.sense,
                    base_rhs: row.rhs,
                    basis_state,
                    terms: Arc::clone(&compiled.terms),
                }
            })
            .collect();
        let ctx = CompileCtx {
            basis,
            base_primal: &base_primal,
            variable_bounds: &variable_bounds,
            variable_fixed_in_basis: &variable_fixed_in_basis,
            constraints: &constraints,
            activities: &plan.activities,
            obj_coeffs: &plan.validated.obj_coeffs,
            feas_tol,
        };
        let mut rows = Vec::with_capacity(constraints.len());
        let mut row_lookup = BTreeMap::new();
        for (index, check) in constraints.iter().enumerate() {
            let meta = plan.activities.get(index)?;
            row_lookup.insert(check.name.clone(), index);
            rows.push(compile_row(index, check, meta, &ctx));
        }
        Some(Self {
            base_objective,
            variable_names,
            base_primal,
            variable_bounds,
            variable_fixed_in_basis,
            rows,
            row_lookup,
            constraints,
            feasibility_tolerance: feas_tol,
        })
    }

    /// Per-row certified basis-stability metadata in declared constraint order.
    #[must_use]
    pub fn rows(&self) -> &[RowSensitivity] {
        &self.rows
    }

    /// Resolve a constraint name to its compiled row index.
    #[must_use]
    pub fn row_index(&self, name: &str) -> Option<usize> {
        self.row_lookup.get(name).copied()
    }

    /// Check whether every named RHS override stays inside its 1D stability box.
    #[must_use]
    pub fn contains_all_named(&self, rhs_overrides: &BTreeMap<String, f64>) -> bool {
        rhs_overrides.iter().all(|(name, &new_rhs)| {
            self.row_lookup
                .get(name)
                .and_then(|&index| self.rows.get(index))
                .is_some_and(|row| row.within_box(new_rhs, self.feasibility_tolerance))
        })
    }

    /// Check whether every indexed RHS override stays inside its 1D stability box.
    #[must_use]
    pub fn contains_all_indexed(&self, updates: &[(usize, f64)]) -> bool {
        updates.iter().all(|&(index, new_rhs)| {
            self.rows
                .get(index)
                .is_some_and(|row| row.within_box(new_rhs, self.feasibility_tolerance))
        })
    }

    /// Evaluate named RHS overrides using pure affine arithmetic (`x_base + M * delta`).
    /// Returns `None` if any override leaves the certified basis-stability polytope.
    #[must_use]
    pub fn evaluate_named(
        &self,
        rhs_overrides: &BTreeMap<String, f64>,
    ) -> Option<SensitivityEvaluation> {
        let mut updates = Vec::with_capacity(rhs_overrides.len());
        for (name, &new_rhs) in rhs_overrides {
            let index = *self.row_lookup.get(name)?;
            updates.push((index, new_rhs));
        }
        self.evaluate_indexed(&updates)
    }

    /// Evaluate indexed `(row_index, new_rhs)` overrides using pure affine
    /// arithmetic (`x_base + M * delta`) with full strong-duality certification.
    /// Returns `None` if any variable or constraint exits the optimal basis.
    #[must_use]
    #[allow(
        clippy::arithmetic_side_effects,
        clippy::float_cmp,
        reason = "affine sensitivity evaluation performs direct floating-point linear algebra"
    )]
    pub fn evaluate_indexed(&self, updates: &[(usize, f64)]) -> Option<SensitivityEvaluation> {
        let tol = self.feasibility_tolerance;
        let mut deduped = BTreeMap::new();
        for &(index, new_rhs) in updates {
            let row = self.rows.get(index)?;
            if !row.within_box(new_rhs, tol) {
                return None;
            }
            deduped.insert(index, new_rhs);
        }
        let mut primal_moves = false;
        let mut obj_delta = 0.0_f64;
        for (&index, &new_rhs) in &deduped {
            let row = self.rows.get(index)?;
            let delta = new_rhs - row.base_rhs;
            if delta != 0.0 && !row.primal_rates.is_empty() {
                primal_moves = true;
            }
            obj_delta += row.objective_rate * delta;
        }
        if !obj_delta.is_finite() {
            return None;
        }
        let objective_value = normalize_float(self.base_objective + obj_delta);
        let objective_delta = normalize_float(objective_value - self.base_objective);
        if !objective_value.is_finite() || !objective_delta.is_finite() {
            return None;
        }
        let mut primal = self.base_primal.clone();
        if !primal_moves {
            let newly_binding = self.verify_stationary_rows(&deduped, &primal)?;
            return Some(SensitivityEvaluation {
                route: OptimizationRoutePolicy::Tier0Sensitivity,
                objective_value,
                objective_delta,
                primal,
                changed_variables: BTreeMap::new(),
                newly_binding_constraints: newly_binding,
            });
        }
        for (&index, &new_rhs) in &deduped {
            let row = self.rows.get(index)?;
            let delta = new_rhs - row.base_rhs;
            if delta == 0.0 {
                continue;
            }
            for &(var_idx, rate) in &row.primal_rates {
                let slot = primal.get_mut(var_idx)?;
                *slot += rate * delta;
            }
        }
        let changed_variables = self.certify_primal(&mut primal)?;
        let newly_binding = self.certify_constraints(&deduped, &primal)?;
        Some(SensitivityEvaluation {
            route: OptimizationRoutePolicy::Tier0Sensitivity,
            objective_value,
            objective_delta,
            primal,
            changed_variables,
            newly_binding_constraints: newly_binding,
        })
    }

    fn verify_stationary_rows(
        &self,
        deduped: &BTreeMap<usize, f64>,
        primal: &[f64],
    ) -> Option<Vec<String>> {
        let tol = self.feasibility_tolerance;
        let mut newly_binding = Vec::new();
        for (&index, &new_rhs) in deduped {
            let check = self.constraints.get(index)?;
            let lhs = eval_row_terms(&check.terms, primal);
            if row_violation(check.sense, lhs, new_rhs) > tol {
                return None;
            }
            if !check.basis_state.is_base_binding() && is_binding(lhs, new_rhs, tol) {
                newly_binding.push(check.name.clone());
            }
        }
        Some(newly_binding)
    }

    #[allow(
        clippy::arithmetic_side_effects,
        clippy::float_cmp,
        reason = "primal certification checks variable bounds and compares canonical values"
    )]
    fn certify_primal(&self, primal: &mut [f64]) -> Option<BTreeMap<String, VariableChange>> {
        let tol = self.feasibility_tolerance;
        let mut changed = BTreeMap::new();
        for (var_idx, value) in primal.iter_mut().enumerate() {
            if !value.is_finite() {
                return None;
            }
            let &(lb, ub) = self.variable_bounds.get(var_idx)?;
            if (lb.is_finite() && *value < lb - tol) || (ub.is_finite() && *value > ub + tol) {
                return None;
            }
            if lb.is_finite() && (*value - lb).abs() <= BOUND_SNAP_TOL {
                *value = lb;
            }
            if ub.is_finite() && (*value - ub).abs() <= BOUND_SNAP_TOL {
                *value = ub;
            }
            *value = normalize_float(*value);
            let before = *self.base_primal.get(var_idx)?;
            if *self.variable_fixed_in_basis.get(var_idx)? && (*value - before).abs() > tol {
                return None;
            }
            if *value != before {
                let name = self.variable_names.get(var_idx)?;
                changed.insert(
                    name.clone(),
                    VariableChange {
                        before,
                        after: *value,
                    },
                );
            }
        }
        Some(changed)
    }

    #[allow(
        clippy::arithmetic_side_effects,
        reason = "constraint certification verifies primal feasibility and complementary slackness"
    )]
    fn certify_constraints(
        &self,
        deduped: &BTreeMap<usize, f64>,
        primal: &[f64],
    ) -> Option<Vec<String>> {
        let tol = self.feasibility_tolerance;
        let mut newly_binding = Vec::new();
        for (row_idx, check) in self.constraints.iter().enumerate() {
            let rhs = deduped.get(&row_idx).copied().unwrap_or(check.base_rhs);
            let lhs = eval_row_terms(&check.terms, primal);
            if !lhs.is_finite() || row_violation(check.sense, lhs, rhs) > tol {
                return None;
            }
            if check.basis_state.requires_equality() && (lhs - rhs).abs() > tol {
                return None;
            }
            if !check.basis_state.is_base_binding() && is_binding(lhs, rhs, tol) {
                newly_binding.push(check.name.clone());
            }
        }
        Some(newly_binding)
    }
}

#[derive(Debug, Clone, Copy)]
enum ProbeDomain {
    Both,
    PositiveOnly,
    NegativeOnly,
}

impl ProbeDomain {
    const fn initial_bounds(self) -> (f64, f64) {
        match self {
            Self::Both => (f64::NEG_INFINITY, f64::INFINITY),
            Self::PositiveOnly => (0.0, f64::INFINITY),
            Self::NegativeOnly => (f64::NEG_INFINITY, 0.0),
        }
    }
}

struct CompileCtx<'a> {
    basis: &'a WarmBasis,
    base_primal: &'a [f64],
    variable_bounds: &'a [(f64, f64)],
    variable_fixed_in_basis: &'a [bool],
    constraints: &'a [SensitivityRowCheck],
    activities: &'a [ConstraintActivity],
    obj_coeffs: &'a [f64],
    feas_tol: f64,
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_cmp,
    reason = "basis-stability compilation checks zero duals and builds exact RHS intervals"
)]
fn compile_row(
    index: usize,
    check: &SensitivityRowCheck,
    meta: &ConstraintActivity,
    ctx: &CompileCtx<'_>,
) -> RowSensitivity {
    let degenerate = RowSensitivity {
        row_index: index,
        row_name: check.name.clone(),
        base_rhs: check.base_rhs,
        rhs_min: check.base_rhs,
        rhs_max: check.base_rhs,
        objective_rate: 0.0,
        primal_rates: Vec::new(),
    };
    if check.terms.is_empty() {
        let (rhs_min, rhs_max) = stationary_bounds(check.sense, 0.0, check.base_rhs);
        return RowSensitivity {
            rhs_min,
            rhs_max,
            ..degenerate
        };
    }
    if !meta.binding && meta.shadow_price == Some(0.0) && check.sense != ConstraintSense::Eq {
        let (rhs_min, rhs_max) = stationary_bounds(check.sense, meta.lhs, check.base_rhs);
        return RowSensitivity {
            rhs_min,
            rhs_max,
            ..degenerate
        };
    }
    let Some(handle) = ctx.basis.rows.get(index).copied().flatten() else {
        return degenerate;
    };
    let step = power_of_two_step(check.base_rhs);
    let plus = probe_direction(index, handle, check.base_rhs, step, ctx);
    let minus = probe_direction(index, handle, check.base_rhs, -step, ctx);
    let (rates, objective_rate, domain) = match (plus, minus) {
        (Some((rp, op)), Some((rm, _))) if rates_agree(&rp, &rm) => (rp, op, ProbeDomain::Both),
        (Some((rp, op)), None) => (rp, op, ProbeDomain::PositiveOnly),
        (None, Some((rm, om))) => (rm, om, ProbeDomain::NegativeOnly),
        (Some(_), Some(_)) | (None, None) => return degenerate,
    };
    let Some((delta_min, delta_max)) = ratio_test_bounds(index, &rates, domain, ctx) else {
        return degenerate;
    };
    let rhs_min = if delta_min.is_finite() {
        normalize_float(check.base_rhs + delta_min)
    } else {
        f64::NEG_INFINITY
    };
    let rhs_max = if delta_max.is_finite() {
        normalize_float(check.base_rhs + delta_max)
    } else {
        f64::INFINITY
    };
    RowSensitivity {
        rhs_min,
        rhs_max,
        objective_rate: normalize_float(objective_rate),
        primal_rates: rates,
        ..degenerate
    }
}

fn stationary_bounds(sense: ConstraintSense, lhs: f64, base_rhs: f64) -> (f64, f64) {
    match sense {
        ConstraintSense::Le => (lhs.min(base_rhs), f64::INFINITY),
        ConstraintSense::Ge => (f64::NEG_INFINITY, lhs.max(base_rhs)),
        ConstraintSense::Eq => (base_rhs, base_rhs),
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "exact ratio test over variable bounds and slacks uses floating-point division"
)]
fn ratio_test_bounds(
    row_index: usize,
    rates: &[(usize, f64)],
    domain: ProbeDomain,
    ctx: &CompileCtx<'_>,
) -> Option<(f64, f64)> {
    let mut dense_rates = vec![0.0_f64; ctx.base_primal.len()];
    for &(var_idx, rate) in rates {
        if let Some(slot) = dense_rates.get_mut(var_idx) {
            *slot = rate;
        }
    }
    let (mut delta_min, mut delta_max) = domain.initial_bounds();
    for &(var_idx, rate) in rates {
        let &(lb, ub) = ctx.variable_bounds.get(var_idx)?;
        let &x0 = ctx.base_primal.get(var_idx)?;
        if rate > 0.0 {
            if lb.is_finite() {
                delta_min = delta_min.max((lb - x0) / rate);
            }
            if ub.is_finite() {
                delta_max = delta_max.min((ub - x0) / rate);
            }
        } else if rate < 0.0 {
            if ub.is_finite() {
                delta_min = delta_min.max((ub - x0) / rate);
            }
            if lb.is_finite() {
                delta_max = delta_max.min((lb - x0) / rate);
            }
        }
    }
    for (other_idx, other) in ctx.constraints.iter().enumerate() {
        let other_meta = ctx.activities.get(other_idx)?;
        let lhs_rate = eval_row_terms(&other.terms, &dense_rates);
        let net_rate = if other_idx == row_index {
            lhs_rate - 1.0
        } else {
            lhs_rate
        };
        let row_slack = other_meta.slack.max(0.0);
        match other.sense {
            ConstraintSense::Le => {
                if net_rate > RATE_ZERO_TOL {
                    delta_max = delta_max.min(row_slack / net_rate);
                } else if net_rate < -RATE_ZERO_TOL {
                    delta_min = delta_min.max(row_slack / net_rate);
                }
            }
            ConstraintSense::Ge => {
                if net_rate > RATE_ZERO_TOL {
                    delta_min = delta_min.max(-row_slack / net_rate);
                } else if net_rate < -RATE_ZERO_TOL {
                    delta_max = delta_max.min(-row_slack / net_rate);
                }
            }
            ConstraintSense::Eq => {
                if net_rate.abs() > BASIS_AGREE_TOL {
                    return None;
                }
            }
        }
    }
    Some((delta_min.min(0.0), delta_max.max(0.0)))
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "finite-difference basis probe computes exact linear rates against the warm basis"
)]
fn probe_direction(
    row_index: usize,
    handle: microlp::Constraint,
    base_rhs: f64,
    signed_step: f64,
    ctx: &CompileCtx<'_>,
) -> Option<(Vec<(usize, f64)>, f64)> {
    let outcome = ctx
        .basis
        .solution
        .clone()
        .set_rhs(handle, base_rhs + signed_step)
        .ok()?;
    if !outcome.is_optimal() {
        return None;
    }
    let sol = outcome.into_solution().ok()?;
    let mut dense_rates = vec![0.0_f64; ctx.base_primal.len()];
    let mut sparse_rates = Vec::new();
    for (var_idx, (_, _, var_handle)) in ctx.basis.columns.iter().enumerate() {
        let probed = sol.var_value(*var_handle);
        let before = *ctx.base_primal.get(var_idx)?;
        if !probed.is_finite() {
            return None;
        }
        if *ctx.variable_fixed_in_basis.get(var_idx)? && (probed - before).abs() > ctx.feas_tol {
            return None;
        }
        let rate = (probed - before) / signed_step;
        if !rate.is_finite() {
            return None;
        }
        if rate.abs() > RATE_ZERO_TOL {
            if let Some(slot) = dense_rates.get_mut(var_idx) {
                *slot = rate;
            }
            sparse_rates.push((var_idx, rate));
        }
    }
    for (other_idx, other) in ctx.constraints.iter().enumerate() {
        if !other.basis_state.requires_equality() {
            continue;
        }
        let lhs_rate = eval_row_terms(&other.terms, &dense_rates);
        let expected = if other_idx == row_index { 1.0 } else { 0.0 };
        if (lhs_rate - expected).abs() > BASIS_AGREE_TOL {
            return None;
        }
    }
    let objective_rate = sparse_rates.iter().fold(0.0_f64, |acc, &(var_idx, rate)| {
        acc + ctx.obj_coeffs.get(var_idx).copied().unwrap_or(0.0) * rate
    });
    objective_rate
        .is_finite()
        .then_some((sparse_rates, objective_rate))
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "comparing sparse slope columns uses direct floating-point subtraction"
)]
fn rates_agree(a: &[(usize, f64)], b: &[(usize, f64)]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).all(|(&(idx_a, val_a), &(idx_b, val_b))| {
        idx_a == idx_b && (val_a - val_b).abs() <= BASIS_AGREE_TOL
    })
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "power-of-two scaling avoids IEEE-754 division drift during basis probing"
)]
fn power_of_two_step(rhs: f64) -> f64 {
    let mut step = 1.0_f64 / 1024.0;
    let target = rhs.abs() * (1.0_f64 / 1_048_576.0);
    while step < target && step.is_finite() {
        step *= 2.0;
    }
    step
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "dot product of sparse row terms uses direct floating-point arithmetic"
)]
fn eval_row_terms(terms: &[(usize, f64)], values: &[f64]) -> f64 {
    terms.iter().fold(0.0_f64, |acc, &(index, coeff)| {
        acc + coeff * values.get(index).copied().unwrap_or(0.0)
    })
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "constraint residual calculation uses direct floating-point negation"
)]
fn row_violation(sense: ConstraintSense, lhs: f64, rhs: f64) -> f64 {
    (-slack(sense, lhs, rhs)).max(0.0)
}
