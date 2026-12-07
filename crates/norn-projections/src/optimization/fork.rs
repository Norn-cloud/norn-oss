//! Shared, immutable single-objective optimization plans and sparse what-if edits.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};

use norn_ir::JsonValue;

use super::super::PriorityTier;
use super::super::bridge::{bound_json, hash_problem_json};
use super::super::microlp_backend::{
    ValidatedModel, ValidatedRow, WarmBasis, compute_max_violation, domain_bounds,
    evaluate_objective, finish_solution, solve_prevalidated, validate_model,
};
use super::super::receipt::OptimizationReceipt;
use super::{
    ConstraintSense, LinearConstraint, MilpProblem, ObjectiveSense, SolveError, SolveOutcome,
    SolveStatus, SolverConfig, VariableKind, normalize_float, validate_config,
};

#[path = "fork/sensitivity.rs"]
mod sensitivity;
#[path = "fork/wire.rs"]
mod wire;
pub use sensitivity::{
    DEFAULT_FRAME_BUDGET_MS, LinearSensitivityPatch, OptimizationRoutePolicy, ProblemStructure,
    RowSensitivity, SensitivityEvaluation, TIER1_LP_MAX_CONSTRAINTS, TIER1_LP_MAX_NNZ,
    TIER1_LP_MAX_VARS, TIER1_MILP_MAX_INTEGER_VARS, TIER1_MILP_MAX_NNZ, TIER1_MILP_MAX_VARS,
};
pub use wire::{BasePlanRequest, MAX_FORK_CONSTRAINTS, MAX_FORK_VARIABLES, session_json};

#[cfg(test)]
#[path = "fork/tests.rs"]
mod tests;

/// Stable object IDs mapped to the names of their variables and constraint rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptimizationObjectBindings {
    /// Variables to clamp when this object is masked.
    pub variables: BTreeMap<String, Vec<String>>,
    /// Rows associated with each object. Scope masking leaves these constraints active.
    pub constraints: BTreeMap<String, Vec<String>>,
}

/// Optional replacements for a decision variable's original bounds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BoundOverride {
    /// New lower bound.
    pub lower: Option<f64>,
    /// New upper bound.
    pub upper: Option<f64>,
}

/// Sparse edits applied independently to an immutable base.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OptimizationForkOverlay {
    /// Replacement RHS values keyed by constraint name.
    pub rhs_overrides: BTreeMap<String, f64>,
    /// Replacement bounds keyed by variable name.
    pub bound_overrides: BTreeMap<String, BoundOverride>,
    /// Replacement objective coefficients keyed by variable name.
    pub weight_overrides: BTreeMap<String, f64>,
    /// Additional constraints in declaration order.
    pub extra_constraints: Vec<LinearConstraint>,
    /// Object IDs whose mapped variables are fixed at zero. Overrides explicit bounds.
    pub masked_object_ids: BTreeSet<String>,
}

/// Base constraint activity, slack, and available LP shadow price.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConstraintActivity {
    /// Evaluated left-hand side at the base optimum.
    pub lhs: f64,
    /// Signed distance to the constraint boundary, or negative residual for an equality.
    pub slack: f64,
    /// Whether the declared constraint binds within the feasibility tolerance.
    pub binding: bool,
    /// LP dual value, when the backend exposes it.
    pub shadow_price: Option<f64>,
}

/// A validated, solved plan. Clone its owning `Arc` to share a plan between operators.
#[derive(Debug)]
pub struct SolvedBasePlan {
    problem: MilpProblem,
    config: SolverConfig,
    kind: &'static str,
    validated: ValidatedModel,
    problem_json: JsonValue,
    variable_json_indices: Vec<usize>,
    row_indices: BTreeMap<String, usize>,
    object_variables: HashMap<String, Vec<usize>>,
    object_rows: HashMap<String, Vec<usize>>,
    base: SolveOutcome,
    primal_certificate: PrimalCertificate,
    activities: Vec<ConstraintActivity>,
    basis: Option<WarmBasis>,
    reduced_costs: Vec<Option<f64>>,
    receipt: OptimizationReceipt,
    sensitivity: OnceLock<Option<LinearSensitivityPatch>>,
}

#[derive(Debug)]
enum PrimalCertificate {
    Unavailable,
    FeasibleSetContainment,
    LinearDual,
}

/// A change in one canonical primal assignment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VariableChange {
    /// Value in the base receipt.
    pub before: f64,
    /// Value in the fork receipt.
    pub after: f64,
}

/// Exact difference between the base and fork receipts.
#[derive(Debug, Clone, PartialEq)]
pub struct OptimizationForkDiff {
    /// Fork objective minus base objective in their respective objective functions.
    pub objective_delta: f64,
    /// Variables whose canonical assignments changed.
    pub changed_variables: BTreeMap<String, VariableChange>,
    /// Constraints that bind after the edit and were previously slack or absent.
    pub newly_binding_constraints: Vec<String>,
}

/// A fork receipt and, when optimal, its difference from the base.
#[derive(Debug, Clone, PartialEq)]
pub struct OptimizationForkResult {
    /// Canonical receipt for the effective model.
    pub receipt: OptimizationReceipt,
    /// Difference present when the fork produced a certified optimum.
    pub diff: Option<OptimizationForkDiff>,
}

#[derive(Default)]
struct Edits {
    bounds: BTreeMap<usize, (f64, f64)>,
    rhs: BTreeMap<usize, f64>,
    weights: BTreeMap<usize, f64>,
    extra: Vec<ValidatedRow>,
}

impl SolvedBasePlan {
    /// Validate and solve a base once. An all-continuous model can retain an LP basis.
    /// Set `is_milp` to preserve the canonical MILP receipt kind for a mixed-integer model.
    pub fn solve(
        problem: MilpProblem,
        is_milp: bool,
        bindings: &OptimizationObjectBindings,
        config: SolverConfig,
    ) -> Result<Arc<Self>, SolveError> {
        validate_config(&config)?;
        for variable in &problem.variables {
            if !is_milp && variable.kind != VariableKind::Continuous {
                return Err(SolveError::NonContinuousVariableInLp(variable.name.clone()));
            }
            validate_bounds(&variable.name, variable.lower, variable.upper)?;
        }
        let validated = validate_model(&problem, config.feasibility_tolerance)?;
        let mut row_indices = BTreeMap::new();
        for (index, row) in problem.constraints.iter().enumerate() {
            if row.name.trim().is_empty() || row_indices.insert(row.name.clone(), index).is_some() {
                return Err(invalid(format!(
                    "duplicate or empty constraint name `{}`",
                    row.name
                )));
            }
        }
        let object_variables = compile_bindings(&bindings.variables, &validated.indices)?;
        let object_rows = compile_bindings(&bindings.constraints, &row_indices)?;
        let mut basis = None;
        let base = solve_prevalidated(&problem, &config, &validated, Some(&mut basis))?;
        let kind = if is_milp { "milp" } else { "lp" };
        let mut problem_json = problem.to_json();
        if let JsonValue::Object(fields) = &mut problem_json {
            fields.insert("kind".to_owned(), JsonValue::String(kind.to_owned()));
        }
        let receipt = make_receipt(kind, &problem_json, &base)?;
        let activities = if base.status == SolveStatus::Optimal {
            problem
                .constraints
                .iter()
                .enumerate()
                .map(|(index, row)| {
                    let lhs = activity(row, &base.solution);
                    let shadow_price = basis.as_ref().and_then(|basis| {
                        basis
                            .rows
                            .get(index)
                            .copied()
                            .flatten()
                            .and_then(|handle| basis.solution.dual(handle))
                    });
                    ConstraintActivity {
                        lhs,
                        slack: slack(row.sense, lhs, row.rhs),
                        binding: is_binding(lhs, row.rhs, config.feasibility_tolerance),
                        shadow_price,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let reduced_costs = basis.as_ref().map_or_else(Vec::new, |basis| {
            basis
                .columns
                .iter()
                .map(|(_, _, var)| basis.solution.reduced_cost(*var))
                .collect()
        });
        let mut variable_json_indices = vec![0; problem.variables.len()];
        for (json_index, index) in validated.indices.values().copied().enumerate() {
            if let Some(slot) = variable_json_indices.get_mut(index) {
                *slot = json_index;
            }
        }
        let primal_certificate =
            classify_primal_certificate(&problem, &validated, &base, basis.is_some());
        Ok(Arc::new(Self {
            problem,
            config,
            kind,
            validated,
            problem_json,
            variable_json_indices,
            row_indices,
            object_variables,
            object_rows,
            base,
            primal_certificate,
            activities,
            basis,
            reduced_costs,
            receipt,
            sensitivity: OnceLock::new(),
        }))
    }

    /// The canonical receipt for the unchanged base.
    #[must_use]
    pub const fn receipt(&self) -> &OptimizationReceipt {
        &self.receipt
    }

    /// Compiled variable indices associated with an object.
    #[must_use]
    pub fn variable_indices(&self, object_id: &str) -> Option<&[usize]> {
        self.object_variables.get(object_id).map(Vec::as_slice)
    }

    /// Compiled constraint row indices associated with an object.
    #[must_use]
    pub fn constraint_indices(&self, object_id: &str) -> Option<&[usize]> {
        self.object_rows.get(object_id).map(Vec::as_slice)
    }

    /// Binding and slack metadata in declared row order.
    #[must_use]
    pub fn constraint_activities(&self) -> &[ConstraintActivity] {
        &self.activities
    }

    /// Number of declared base rows.
    #[must_use]
    pub const fn constraint_count(&self) -> usize {
        self.problem.constraints.len()
    }

    /// Declared constraint name for a compiled row index.
    #[must_use]
    pub fn constraint_name(&self, index: usize) -> Option<&str> {
        self.problem
            .constraints
            .get(index)
            .map(|row| row.name.as_str())
    }

    /// Structural matrix dimensions of the compiled base model.
    #[must_use]
    pub fn structure(&self) -> ProblemStructure {
        ProblemStructure {
            n_vars: self.problem.variables.len(),
            n_constraints: self.problem.constraints.len(),
            nnz: self
                .validated
                .rows
                .iter()
                .fold(0_usize, |acc, row| acc.saturating_add(row.terms.len())),
            n_integer_vars: self
                .problem
                .variables
                .iter()
                .filter(|var| var.kind != VariableKind::Continuous)
                .count(),
        }
    }

    /// Pre-compiled Tier-0 linear sensitivity patch for continuous LP bases.
    /// Computed once on demand and retained for subsequent interactive drags.
    #[must_use]
    pub fn sensitivity_patch(&self) -> Option<&LinearSensitivityPatch> {
        self.sensitivity
            .get_or_init(|| LinearSensitivityPatch::compile(self))
            .as_ref()
    }

    /// Evaluate sparse RHS overrides purely affinely (`x_base + M * delta`) when
    /// they remain inside the certified basis-stability box `[rhs_min, rhs_max]`.
    #[must_use]
    pub fn evaluate_sensitivity(
        &self,
        rhs_overrides: &BTreeMap<String, f64>,
    ) -> Option<SensitivityEvaluation> {
        self.sensitivity_patch()?.evaluate_named(rhs_overrides)
    }

    /// Evaluate indexed `(row_index, new_rhs)` overrides purely affinely without
    /// string lookups or JSON deserialization.
    #[must_use]
    pub fn evaluate_sensitivity_indexed(
        &self,
        updates: &[(usize, f64)],
    ) -> Option<SensitivityEvaluation> {
        self.sensitivity_patch()?.evaluate_indexed(updates)
    }

    /// Deterministically classify an overlay into Tier 0 (affine sensitivity),
    /// Tier 1 (exact WASM solve), or Tier 2 (native server with relaxed preview).
    #[must_use]
    pub fn classify_route(
        &self,
        overlay: &OptimizationForkOverlay,
        last_solve_ms: Option<f64>,
        frame_budget_ms: f64,
    ) -> OptimizationRoutePolicy {
        let effective = self
            .structure()
            .with_extra_constraints(&overlay.extra_constraints);
        let rhs_only = overlay.bound_overrides.is_empty()
            && overlay.weight_overrides.is_empty()
            && overlay.extra_constraints.is_empty()
            && overlay.masked_object_ids.is_empty();
        let within_box = rhs_only && self.evaluate_sensitivity(&overlay.rhs_overrides).is_some();
        OptimizationRoutePolicy::classify(effective, within_box, last_solve_ms, frame_budget_ms)
    }

    /// Apply an overlay directly to the shared numeric model.
    #[allow(
        clippy::arithmetic_side_effects,
        clippy::float_cmp,
        reason = "the diff compares canonical assignments and subtracts certified objective values"
    )]
    pub fn fork(
        &self,
        overlay: &OptimizationForkOverlay,
    ) -> Result<OptimizationForkResult, SolveError> {
        let edits = self.compile_edits(overlay)?;
        if edits.bounds.is_empty()
            && edits.rhs.is_empty()
            && edits.weights.is_empty()
            && edits.extra.is_empty()
        {
            return Ok(OptimizationForkResult {
                receipt: self.receipt.clone(),
                diff: self.receipt.objective_value.map(|_| OptimizationForkDiff {
                    objective_delta: 0.0,
                    changed_variables: BTreeMap::new(),
                    newly_binding_constraints: Vec::new(),
                }),
            });
        }
        let reuse = self.can_reuse_primal(&edits, overlay);
        let (receipt, newly_binding_constraints) = if reuse {
            let mut outcome = self.base.clone();
            outcome.simplex_iterations = 0;
            outcome.bnb_nodes_explored = 0;
            if !edits.weights.is_empty() {
                let mut objective = self.problem.objective.clone();
                for (&index, &weight) in &edits.weights {
                    if let Some(var) = self.problem.variables.get(index) {
                        objective.terms.insert(var.name.clone(), weight);
                    }
                }
                outcome.objective_value = Some(evaluate_objective(&objective, &outcome.solution));
            }
            let receipt = make_receipt(self.kind, &self.edited_json(&edits, overlay), &outcome)?;
            (receipt, self.reused_binding(&edits, overlay))
        } else {
            let problem = self.edited_problem(&edits, overlay);
            let outcome = match self.warm_solve(&edits, &problem) {
                Some(outcome) => outcome,
                None => self.solve_edited(&edits, &problem)?,
            };
            let binding = if outcome.status == SolveStatus::Optimal {
                problem
                    .constraints
                    .iter()
                    .enumerate()
                    .filter(|(index, row)| {
                        self.newly_binding(*index, activity(row, &outcome.solution), row.rhs)
                    })
                    .map(|(_, row)| row.name.clone())
                    .collect()
            } else {
                Vec::new()
            };
            (
                make_receipt(self.kind, &self.edited_json(&edits, overlay), &outcome)?,
                binding,
            )
        };
        let diff = self
            .receipt
            .objective_value
            .zip(receipt.objective_value)
            .map(|(before, after)| OptimizationForkDiff {
                objective_delta: after - before,
                changed_variables: receipt
                    .solution
                    .iter()
                    .filter_map(|(name, &after)| {
                        let &before = self.receipt.solution.get(name)?;
                        (before != after).then(|| (name.clone(), VariableChange { before, after }))
                    })
                    .collect(),
                newly_binding_constraints,
            });
        if diff
            .as_ref()
            .is_some_and(|diff| !diff.objective_delta.is_finite())
        {
            return Err(invalid("objective delta overflowed"));
        }
        Ok(OptimizationForkResult { receipt, diff })
    }

    fn compile_edits(&self, overlay: &OptimizationForkOverlay) -> Result<Edits, SolveError> {
        let mut edits = Edits::default();
        for (name, change) in &overlay.bound_overrides {
            let index = variable_index(&self.validated, name)?;
            if let Some(var) = self.problem.variables.get(index) {
                let lower = change.lower.unwrap_or(var.lower);
                let upper = change.upper.unwrap_or(var.upper);
                validate_bounds(name, lower, upper)?;
                edits.bounds.insert(index, (lower, upper));
            }
        }
        for id in &overlay.masked_object_ids {
            let indices = self
                .variable_indices(id)
                .ok_or_else(|| invalid(format!("unknown object ID `{id}`")))?;
            for &index in indices {
                edits.bounds.insert(index, (0.0, 0.0));
            }
        }
        for (name, &rhs) in &overlay.rhs_overrides {
            let index = self
                .row_indices
                .get(name)
                .ok_or_else(|| invalid(format!("unknown constraint `{name}`")))?;
            if !rhs.is_finite() {
                return Err(invalid(format!("non-finite RHS on constraint `{name}`")));
            }
            edits.rhs.insert(*index, rhs);
        }
        for (name, &coefficient) in &overlay.weight_overrides {
            if !coefficient.is_finite() {
                return Err(invalid(format!(
                    "non-finite objective coefficient on `{name}`"
                )));
            }
            edits
                .weights
                .insert(variable_index(&self.validated, name)?, coefficient);
        }
        let mut names = BTreeSet::new();
        for row in &overlay.extra_constraints {
            if row.name.trim().is_empty()
                || self.row_indices.contains_key(&row.name)
                || !names.insert(&row.name)
            {
                return Err(invalid(format!(
                    "duplicate or empty constraint name `{}`",
                    row.name
                )));
            }
            edits.extra.push(ValidatedRow::compile(
                row,
                &self.validated.indices,
                self.config.feasibility_tolerance,
            )?);
        }
        Ok(edits)
    }

    /// A feasible unchanged primal stays optimal under feasible-set containment.
    /// Relaxations and objective edits additionally require the base LP duals.
    #[allow(
        clippy::float_cmp,
        reason = "changing an equality RHS never preserves containment"
    )]
    fn can_reuse_primal(&self, edits: &Edits, overlay: &OptimizationForkOverlay) -> bool {
        if matches!(self.primal_certificate, PrimalCertificate::Unavailable) {
            return false;
        }
        let rhs_valid = edits.rhs.iter().all(|(&index, &rhs)| {
            self.problem
                .constraints
                .get(index)
                .zip(self.activities.get(index))
                .is_some_and(|(row, meta)| {
                    let within_original = match row.sense {
                        ConstraintSense::Le => rhs <= row.rhs,
                        ConstraintSense::Ge => rhs >= row.rhs,
                        ConstraintSense::Eq => rhs == row.rhs,
                    };
                    let no_dual_cost =
                        matches!(self.primal_certificate, PrimalCertificate::LinearDual)
                            && meta.shadow_price == Some(0.0);
                    slack(row.sense, meta.lhs, rhs) >= 0.0 && (within_original || no_dual_cost)
                })
        });
        let columns_valid = edits
            .bounds
            .keys()
            .chain(edits.weights.keys())
            .all(|&index| self.can_reuse_column(edits, index));
        rhs_valid
            && columns_valid
            && overlay.extra_constraints.iter().all(|row| {
                let lhs = activity(row, &self.base.solution);
                lhs.is_finite() && slack(row.sense, lhs, row.rhs) >= 0.0
            })
    }

    /// Check that the adjusted reduced cost matches the unchanged primal's new bound status.
    #[allow(
        clippy::arithmetic_side_effects,
        clippy::float_cmp,
        reason = "the dual certificate tests exact coefficient changes and complementary slackness"
    )]
    fn can_reuse_column(&self, edits: &Edits, index: usize) -> bool {
        let Some(var) = self.problem.variables.get(index) else {
            return false;
        };
        let Some(&value) = self.base.solution.get(&var.name) else {
            return false;
        };
        let (lower, upper) = edits
            .bounds
            .get(&index)
            .copied()
            .unwrap_or((var.lower, var.upper));
        if value < lower || value > upper {
            return false;
        }
        let before = self
            .problem
            .objective
            .terms
            .get(&var.name)
            .copied()
            .unwrap_or(0.0);
        let after = edits.weights.get(&index).copied().unwrap_or(before);
        if after == before && lower >= var.lower && upper <= var.upper {
            return true;
        }
        if !matches!(self.primal_certificate, PrimalCertificate::LinearDual) {
            return false;
        }
        let Some(Some(cost)) = self.reduced_costs.get(index).copied() else {
            return false;
        };
        let sign = if self.problem.objective.sense == ObjectiveSense::Minimize {
            1.0
        } else {
            -1.0
        };
        let adjusted = sign * (cost + (after - before));
        adjusted.is_finite()
            && (adjusted == 0.0
                || (adjusted > 0.0 && value == lower)
                || (adjusted < 0.0 && value == upper))
    }

    fn newly_binding(&self, index: usize, lhs: f64, rhs: f64) -> bool {
        is_binding(lhs, rhs, self.config.feasibility_tolerance)
            && !self.activities.get(index).is_some_and(|meta| meta.binding)
    }

    fn reused_binding(&self, edits: &Edits, overlay: &OptimizationForkOverlay) -> Vec<String> {
        edits
            .rhs
            .iter()
            .filter_map(|(&index, &rhs)| {
                let row = self.problem.constraints.get(index)?;
                let meta = self.activities.get(index)?;
                self.newly_binding(index, meta.lhs, rhs)
                    .then(|| row.name.clone())
            })
            .chain(
                overlay
                    .extra_constraints
                    .iter()
                    .filter(|row| {
                        is_binding(
                            activity(row, &self.base.solution),
                            row.rhs,
                            self.config.feasibility_tolerance,
                        )
                    })
                    .map(|row| row.name.clone()),
            )
            .collect()
    }

    fn edited_problem(&self, edits: &Edits, overlay: &OptimizationForkOverlay) -> MilpProblem {
        let mut problem = self.problem.clone();
        for (&index, &(lower, upper)) in &edits.bounds {
            if let Some(var) = problem.variables.get_mut(index) {
                var.lower = lower;
                var.upper = upper;
            }
        }
        for (&index, &rhs) in &edits.rhs {
            if let Some(row) = problem.constraints.get_mut(index) {
                row.rhs = rhs;
            }
        }
        for (&index, &coefficient) in &edits.weights {
            if let Some(var) = problem.variables.get(index) {
                problem
                    .objective
                    .terms
                    .insert(var.name.clone(), coefficient);
            }
        }
        problem
            .constraints
            .extend(overlay.extra_constraints.iter().cloned());
        problem
    }

    fn solve_edited(
        &self,
        edits: &Edits,
        problem: &MilpProblem,
    ) -> Result<SolveOutcome, SolveError> {
        let mut model = self.validated.clone();
        for (&index, &(lower, upper)) in &edits.bounds {
            if let Some((bounds, var)) = model
                .bounds
                .get_mut(index)
                .zip(problem.variables.get(index))
            {
                *bounds = domain_bounds(var.kind, lower, upper);
            }
        }
        for (&index, &rhs) in &edits.rhs {
            if let Some(row) = model.rows.get_mut(index) {
                row.rhs = rhs;
            }
        }
        for (&index, &weight) in &edits.weights {
            if let Some(coefficient) = model.obj_coeffs.get_mut(index) {
                *coefficient = weight;
            }
        }
        model.rows.extend(edits.extra.iter().cloned());
        solve_prevalidated(problem, &self.config, &model, None)
    }

    /// Continue from the retained basis. General bound replacement uses the numeric fallback.
    #[allow(
        clippy::float_cmp,
        reason = "microlp only exposes exact variable fixing for warm bound edits"
    )]
    fn warm_solve(&self, edits: &Edits, problem: &MilpProblem) -> Option<SolveOutcome> {
        let basis = self.basis.as_ref()?;
        for (&index, &(lower, upper)) in &edits.bounds {
            let &(old_lower, old_upper) = self.validated.bounds.get(index)?;
            if lower != upper || lower < old_lower || upper > old_upper {
                return None;
            }
        }
        let start = basis.solution.stats().lp_iterations;
        let mut solution = basis.solution.clone();
        for (&index, &rhs) in &edits.rhs {
            if let Some(handle) = basis.rows.get(index).copied().flatten() {
                solution =
                    edited_solution(solution.set_rhs(handle, rhs).ok()?, start, &self.config)?;
            } else if self
                .validated
                .rows
                .get(index)
                .is_some_and(|row| slack(row.sense, 0.0, rhs) < -self.config.feasibility_tolerance)
            {
                return None;
            }
        }
        for (&index, &weight) in &edits.weights {
            let &(_, _, handle) = basis.columns.get(index)?;
            solution = edited_solution(
                solution.set_obj_coeff(handle, weight).ok()?,
                start,
                &self.config,
            )?;
        }
        for (&index, &(value, _)) in &edits.bounds {
            let &(_, _, handle) = basis.columns.get(index)?;
            solution = edited_solution(solution.fix_var(handle, value).ok()?, start, &self.config)?;
        }
        for row in &edits.extra {
            if row.terms.is_empty() {
                if row.violation(0.0) > self.config.feasibility_tolerance {
                    return None;
                }
                continue;
            }
            let expr = row.terms.iter().filter_map(|&(idx, coefficient)| {
                basis
                    .columns
                    .get(idx)
                    .map(|&(_, _, handle)| (handle, coefficient))
            });
            let (outcome, _) = solution
                .add_constraint(expr, row.comparison(), row.rhs)
                .ok()?;
            solution = edited_solution(outcome, start, &self.config)?;
        }
        let iterations =
            usize::try_from(solution.stats().lp_iterations.saturating_sub(start)).ok()?;
        let outcome = finish_solution(
            problem,
            &self.config,
            &basis.columns,
            &solution,
            iterations,
            0,
        );
        (outcome.status == SolveStatus::Optimal
            && outcome.max_constraint_violation <= self.config.feasibility_tolerance)
            .then_some(outcome)
    }

    fn edited_json(&self, edits: &Edits, overlay: &OptimizationForkOverlay) -> JsonValue {
        let mut json = self.problem_json.clone();
        let JsonValue::Object(root) = &mut json else {
            return json;
        };
        if let Some(JsonValue::Array(variables)) = root.get_mut("variables") {
            for (&index, &(lower, upper)) in &edits.bounds {
                if let Some(JsonValue::Object(var)) = self
                    .variable_json_indices
                    .get(index)
                    .and_then(|&offset| variables.get_mut(offset))
                {
                    var.insert("lower".to_owned(), bound_json(lower));
                    var.insert("upper".to_owned(), bound_json(upper));
                }
            }
        }
        if let Some(JsonValue::Array(rows)) = root.get_mut("constraints") {
            for (&index, &rhs) in &edits.rhs {
                if let Some(JsonValue::Object(row)) = rows.get_mut(index) {
                    row.insert("rhs".to_owned(), JsonValue::Number(normalize_float(rhs)));
                }
            }
            rows.extend(
                overlay
                    .extra_constraints
                    .iter()
                    .map(super::super::bridge::constraint_to_json),
            );
        }
        if let Some(JsonValue::Array(stages)) = root.get_mut("stages")
            && let Some(JsonValue::Object(stage)) = stages.first_mut()
            && let Some(JsonValue::Object(terms)) = stage.get_mut("terms")
        {
            for (&index, &weight) in &edits.weights {
                if let Some(var) = self.problem.variables.get(index) {
                    terms.insert(var.name.clone(), JsonValue::Number(normalize_float(weight)));
                }
            }
        }
        json
    }
}

fn make_receipt(
    kind: &str,
    problem: &JsonValue,
    outcome: &SolveOutcome,
) -> Result<OptimizationReceipt, SolveError> {
    OptimizationReceipt::from_single_stage(
        hash_problem_json(problem)?,
        PriorityTier::OperationalTarget,
        kind.to_owned(),
        outcome,
        None,
        Vec::new(),
    )
}

fn edited_solution(
    outcome: microlp::SolveOutcome,
    start: u64,
    config: &SolverConfig,
) -> Option<microlp::Solution> {
    let count = usize::try_from(outcome.stats().lp_iterations.saturating_sub(start)).ok()?;
    if !outcome.is_optimal() || count > config.max_simplex_iterations {
        return None;
    }
    outcome.into_solution().ok()
}

fn compile_bindings(
    bindings: &BTreeMap<String, Vec<String>>,
    indices: &BTreeMap<String, usize>,
) -> Result<HashMap<String, Vec<usize>>, SolveError> {
    bindings
        .iter()
        .map(|(id, names)| {
            if id.trim().is_empty() || names.is_empty() {
                return Err(invalid(
                    "object bindings require a nonempty ID and at least one member",
                ));
            }
            let mapped = names
                .iter()
                .map(|name| {
                    indices.get(name).copied().ok_or_else(|| {
                        invalid(format!("object `{id}` refers to unknown member `{name}`"))
                    })
                })
                .collect::<Result<BTreeSet<_>, _>>()?;
            Ok((id.clone(), mapped.into_iter().collect()))
        })
        .collect()
}

fn variable_index(model: &ValidatedModel, name: &str) -> Result<usize, SolveError> {
    model
        .indices
        .get(name)
        .copied()
        .ok_or_else(|| SolveError::UnknownVariable(name.to_owned()))
}

fn validate_bounds(name: &str, lower: f64, upper: f64) -> Result<(), SolveError> {
    if lower.is_nan()
        || upper.is_nan()
        || lower == f64::INFINITY
        || upper == f64::NEG_INFINITY
        || lower > upper
    {
        return Err(invalid(format!("invalid bounds on variable `{name}`")));
    }
    Ok(())
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "evaluating linear constraint activities and slack uses direct floating-point arithmetic"
)]
fn activity(row: &LinearConstraint, solution: &BTreeMap<String, f64>) -> f64 {
    row.terms
        .iter()
        .map(|(name, coefficient)| coefficient * solution.get(name).copied().unwrap_or_default())
        .sum()
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "evaluating linear constraint activities and slack uses direct floating-point arithmetic"
)]
fn slack(sense: ConstraintSense, lhs: f64, rhs: f64) -> f64 {
    match sense {
        ConstraintSense::Le => rhs - lhs,
        ConstraintSense::Ge => lhs - rhs,
        ConstraintSense::Eq => -(lhs - rhs).abs(),
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "evaluating linear constraint activities and slack uses direct floating-point arithmetic"
)]
fn is_binding(lhs: f64, rhs: f64, tolerance: f64) -> bool {
    (lhs - rhs).abs() <= tolerance
}

fn classify_primal_certificate(
    problem: &MilpProblem,
    validated: &ValidatedModel,
    base: &SolveOutcome,
    has_basis: bool,
) -> PrimalCertificate {
    if base.status != SolveStatus::Optimal || compute_max_violation(problem, &base.solution) != 0.0
    {
        return PrimalCertificate::Unavailable;
    }
    if has_basis
        && problem
            .constraints
            .iter()
            .zip(&validated.rows)
            .all(|(row, compiled)| {
                row.terms.values().filter(|&&c| c != 0.0).count() == compiled.terms.len()
            })
    {
        PrimalCertificate::LinearDual
    } else {
        PrimalCertificate::FeasibleSetContainment
    }
}

fn invalid(message: impl Into<String>) -> SolveError {
    SolveError::InvalidNumber(message.into())
}
