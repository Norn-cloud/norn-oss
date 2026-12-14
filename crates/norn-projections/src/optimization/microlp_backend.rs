//! Pure-Rust `microlp` LP/MILP backend adapter with strict budget enforcement
//! and direct primal constraint residual verification (#206, #224).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::solver::{
    ConstraintSense, DecisionVariable, LinearConstraint, LinearObjective, LinearProgram,
    MilpProblem, ObjectiveSense, SolveError, SolveOutcome, SolveStatus, SolverConfig, VariableKind,
    failed_outcome, normalize_float,
};
use crate::common::ZERO_SNAP_TOL;

#[derive(Clone, Copy)]
pub(super) struct ProblemView<'a> {
    pub(super) variables: &'a [DecisionVariable],
    pub(super) constraints: &'a [LinearConstraint],
    pub(super) objective: &'a LinearObjective,
}

impl<'a> From<&'a LinearProgram> for ProblemView<'a> {
    fn from(lp: &'a LinearProgram) -> Self {
        Self {
            variables: &lp.variables,
            constraints: &lp.constraints,
            objective: &lp.objective,
        }
    }
}

impl<'a> From<&'a MilpProblem> for ProblemView<'a> {
    fn from(milp: &'a MilpProblem) -> Self {
        Self {
            variables: &milp.variables,
            constraints: &milp.constraints,
            objective: &milp.objective,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ValidatedRow {
    pub(super) terms: Arc<[(usize, f64)]>,
    pub(super) sense: ConstraintSense,
    pub(super) rhs: f64,
}

impl ValidatedRow {
    pub(super) fn compile(
        constraint: &LinearConstraint,
        indices: &BTreeMap<String, usize>,
        tolerance: f64,
    ) -> Result<Self, SolveError> {
        if !constraint.rhs.is_finite() {
            return Err(SolveError::InvalidNumber(format!(
                "non-finite RHS on constraint `{}`",
                constraint.name
            )));
        }
        let mut terms = Vec::with_capacity(constraint.terms.len());
        for (name, &coefficient) in &constraint.terms {
            if !coefficient.is_finite() {
                return Err(SolveError::InvalidNumber(format!(
                    "non-finite coefficient on `{name}` in constraint `{}`",
                    constraint.name
                )));
            }
            let index = indices
                .get(name)
                .ok_or_else(|| SolveError::UnknownVariable(name.clone()))?;
            if coefficient.abs() > tolerance * 1e-6 {
                terms.push((*index, coefficient));
            }
        }
        Ok(Self {
            terms: terms.into(),
            sense: constraint.sense,
            rhs: constraint.rhs,
        })
    }

    pub(super) fn violation(&self, activity: f64) -> f64 {
        match self.sense {
            ConstraintSense::Le => (activity - self.rhs).max(0.0),
            ConstraintSense::Ge => (self.rhs - activity).max(0.0),
            ConstraintSense::Eq => (activity - self.rhs).abs(),
        }
    }

    pub(super) const fn comparison(&self) -> microlp::ComparisonOp {
        match self.sense {
            ConstraintSense::Le => microlp::ComparisonOp::Le,
            ConstraintSense::Ge => microlp::ComparisonOp::Ge,
            ConstraintSense::Eq => microlp::ComparisonOp::Eq,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ValidatedModel {
    pub(super) bounds: Vec<(f64, f64)>,
    pub(super) obj_coeffs: Vec<f64>,
    pub(super) rows: Vec<ValidatedRow>,
    pub(super) indices: Arc<BTreeMap<String, usize>>,
}

pub(super) type VariableHandles = Vec<(String, VariableKind, microlp::Variable)>;

#[derive(Debug)]
pub(super) struct WarmBasis {
    pub(super) solution: microlp::Solution,
    pub(super) columns: VariableHandles,
    pub(super) rows: Vec<Option<microlp::Constraint>>,
}

pub(super) fn solve_with_microlp(
    problem: ProblemView<'_>,
    config: &SolverConfig,
) -> Result<SolveOutcome, SolveError> {
    let validated = validate_model(problem, config.feasibility_tolerance)?;
    solve_prevalidated(problem, config, &validated, None)
}

pub(super) fn solve_prevalidated<'a>(
    milp: impl Into<ProblemView<'a>>,
    config: &SolverConfig,
    validated: &ValidatedModel,
    retain_basis: Option<&mut Option<WarmBasis>>,
) -> Result<SolveOutcome, SolveError> {
    let milp = milp.into();
    let tolerance = config.feasibility_tolerance;
    if validated.bounds.iter().any(|&(lb, ub)| lb > ub + tolerance)
        || validated
            .rows
            .iter()
            .any(|row| row.terms.is_empty() && row.violation(0.0) > tolerance)
    {
        return Ok(failed_outcome(SolveStatus::Infeasible, 0, 0));
    }

    if milp.variables.is_empty() {
        return Ok(SolveOutcome {
            status: SolveStatus::Optimal,
            objective_value: Some(normalize_float(milp.objective.constant)),
            solution: BTreeMap::new(),
            optimality_gap: Some(0.0),
            max_constraint_violation: 0.0,
            simplex_iterations: 0,
            bnb_nodes_explored: 0,
        });
    }

    let has_integer = milp
        .variables
        .iter()
        .any(|var| var.kind != VariableKind::Continuous);

    if config.max_simplex_iterations == 0 || (has_integer && config.max_bnb_nodes == 0) {
        return Ok(failed_outcome(SolveStatus::WorkBudgetExhausted, 0, 0));
    }

    let (problem, handles, rows) = build_microlp_problem(milp, validated);
    let mut options = microlp::SolveOptions::default();
    options.int_tol = config.integrality_tolerance;
    options.mip_gap = 0.0;
    if has_integer {
        options.node_limit =
            Some(u64::try_from(config.max_bnb_nodes.saturating_sub(1)).unwrap_or(u64::MAX));
    }

    let mut basis = None;
    let outcome = interpret_microlp_result(
        milp,
        config,
        &handles,
        has_integer,
        problem.solve_with(options),
        retain_basis.is_some().then_some(&mut basis),
    )?;
    if let (Some(slot), Some(solution)) = (retain_basis, basis) {
        *slot = Some(WarmBasis {
            solution,
            columns: handles,
            rows,
        });
    }
    Ok(outcome)
}

fn build_microlp_problem(
    milp: ProblemView<'_>,
    validated: &ValidatedModel,
) -> (
    microlp::Problem,
    VariableHandles,
    Vec<Option<microlp::Constraint>>,
) {
    let direction = match milp.objective.sense {
        ObjectiveSense::Minimize => microlp::OptimizationDirection::Minimize,
        ObjectiveSense::Maximize => microlp::OptimizationDirection::Maximize,
    };
    let mut problem = microlp::Problem::new(direction);
    let mut handles = Vec::with_capacity(milp.variables.len());

    for (idx, var) in milp.variables.iter().enumerate() {
        let coeff = validated.obj_coeffs.get(idx).copied().unwrap_or(0.0);
        let (lb, ub) = validated
            .bounds
            .get(idx)
            .copied()
            .unwrap_or((var.lower, var.upper));
        let ub = ub.max(lb);
        let handle = match var.kind {
            VariableKind::Continuous => problem.add_var(coeff, (lb, ub)),
            VariableKind::Integer => problem.add_integer_var(coeff, (lb, ub)),
            VariableKind::Binary => {
                if (lb - 0.0).abs() <= ZERO_SNAP_TOL && (ub - 1.0).abs() <= ZERO_SNAP_TOL {
                    problem.add_binary_var(coeff)
                } else {
                    problem.add_integer_var(coeff, (lb, ub))
                }
            }
        };
        handles.push((var.name.clone(), var.kind, handle));
    }

    let rows = validated
        .rows
        .iter()
        .map(|row| {
            if row.terms.is_empty() {
                return None;
            }
            let expr = row.terms.iter().filter_map(|&(idx, coeff)| {
                handles.get(idx).map(|(_, _, handle)| (*handle, coeff))
            });
            Some(problem.add_constraint(expr, row.comparison(), row.rhs))
        })
        .collect();
    (problem, handles, rows)
}

fn interpret_microlp_result(
    milp: ProblemView<'_>,
    config: &SolverConfig,
    handles: &[(String, VariableKind, microlp::Variable)],
    has_integer: bool,
    result: Result<microlp::SolveOutcome, microlp::Error>,
    retain_basis: Option<&mut Option<microlp::Solution>>,
) -> Result<SolveOutcome, SolveError> {
    match result {
        Err(microlp::Error::Infeasible) => Ok(failed_outcome(SolveStatus::Infeasible, 0, 0)),
        Err(microlp::Error::Unbounded) => Ok(failed_outcome(SolveStatus::Unbounded, 0, 0)),
        Err(microlp::Error::InvalidOptions(msg) | microlp::Error::InvalidOperation(msg)) => {
            Err(SolveError::InvalidNumber(msg))
        }
        Err(_) => Ok(failed_outcome(SolveStatus::WorkBudgetExhausted, 0, 0)),
        Ok(outcome) => {
            let stats = outcome.stats();
            let iters = usize::try_from(stats.lp_iterations).unwrap_or(usize::MAX);
            let nodes = if has_integer {
                usize::try_from(stats.nodes_solved)
                    .unwrap_or(usize::MAX)
                    .saturating_add(1)
            } else {
                0
            };
            if iters > config.max_simplex_iterations || !outcome.is_optimal() {
                return Ok(failed_outcome(
                    SolveStatus::WorkBudgetExhausted,
                    iters,
                    nodes,
                ));
            }
            let Ok(sol) = outcome.into_solution() else {
                return Ok(failed_outcome(
                    SolveStatus::WorkBudgetExhausted,
                    iters,
                    nodes,
                ));
            };
            let verified = finish_solution(milp, config, handles, &sol, iters, nodes);
            if let Some(slot) = retain_basis
                && !has_integer
                && verified.status == SolveStatus::Optimal
            {
                *slot = Some(sol);
            }
            Ok(verified)
        }
    }
}

pub(super) fn finish_solution<'a>(
    milp: impl Into<ProblemView<'a>>,
    config: &SolverConfig,
    handles: &[(String, VariableKind, microlp::Variable)],
    sol: &microlp::Solution,
    iters: usize,
    nodes: usize,
) -> SolveOutcome {
    let milp = milp.into();
    let mut solution = BTreeMap::new();
    for (name, kind, handle) in handles {
        let raw = sol.var_value(*handle);
        let snapped = if *kind == VariableKind::Continuous {
            raw
        } else {
            let rounded = raw.round();
            if (raw - rounded).abs() <= config.integrality_tolerance {
                rounded
            } else {
                raw
            }
        };
        solution.insert(name.clone(), normalize_float(snapped));
    }
    let objective_value = normalize_float(evaluate_objective(milp.objective, &solution));
    let max_constraint_violation = normalize_float(compute_max_violation(milp, &solution));
    if max_constraint_violation > config.feasibility_tolerance.max(1e-6) {
        return failed_outcome(SolveStatus::Infeasible, iters, nodes);
    }
    SolveOutcome {
        status: SolveStatus::Optimal,
        objective_value: Some(objective_value),
        solution,
        optimality_gap: Some(0.0),
        max_constraint_violation,
        simplex_iterations: iters,
        bnb_nodes_explored: nodes,
    }
}

pub(super) fn domain_bounds(kind: VariableKind, lower: f64, upper: f64) -> (f64, f64) {
    match kind {
        VariableKind::Continuous => (lower, upper),
        VariableKind::Integer => (lower.ceil(), upper.floor()),
        VariableKind::Binary => (lower.max(0.0).ceil(), upper.min(1.0).floor()),
    }
}

pub(super) fn validate_model<'a>(
    milp: impl Into<ProblemView<'a>>,
    feas_tol: f64,
) -> Result<ValidatedModel, SolveError> {
    let milp = milp.into();
    let mut name_to_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut bounds = Vec::with_capacity(milp.variables.len());

    for var in milp.variables {
        if var.name.trim().is_empty() || name_to_idx.contains_key(&var.name) {
            return Err(SolveError::DuplicateOrEmptyVariable(var.name.clone()));
        }
        if var.lower.is_nan() || var.upper.is_nan() {
            return Err(SolveError::InvalidNumber(format!(
                "variable `{}` has NaN bound",
                var.name
            )));
        }
        name_to_idx.insert(var.name.clone(), bounds.len());
        bounds.push(domain_bounds(var.kind, var.lower, var.upper));
    }

    if !milp.objective.constant.is_finite() {
        return Err(SolveError::InvalidNumber(
            "objective constant must be finite".to_owned(),
        ));
    }
    let mut obj_coeffs = vec![0.0; bounds.len()];
    for (name, &coeff) in &milp.objective.terms {
        if !coeff.is_finite() {
            return Err(SolveError::InvalidNumber(format!(
                "non-finite objective coefficient on `{name}`"
            )));
        }
        let Some(&idx) = name_to_idx.get(name) else {
            return Err(SolveError::UnknownVariable(name.clone()));
        };
        if let Some(slot) = obj_coeffs.get_mut(idx) {
            *slot += coeff;
        }
    }

    let rows = milp
        .constraints
        .iter()
        .map(|row| ValidatedRow::compile(row, &name_to_idx, feas_tol))
        .collect::<Result<_, _>>()?;

    Ok(ValidatedModel {
        bounds,
        obj_coeffs,
        rows,
        indices: Arc::new(name_to_idx),
    })
}

pub(super) fn evaluate_objective(
    objective: &LinearObjective,
    solution: &BTreeMap<String, f64>,
) -> f64 {
    let mut total = objective.constant;
    for (name, &coeff) in &objective.terms {
        let val = solution.get(name).copied().unwrap_or(0.0);
        total += coeff * val;
    }
    total
}

pub(super) fn compute_max_violation<'a>(
    milp: impl Into<ProblemView<'a>>,
    solution: &BTreeMap<String, f64>,
) -> f64 {
    let milp = milp.into();
    let mut max_viol = 0.0_f64;
    for var in milp.variables {
        let val = solution.get(&var.name).copied().unwrap_or(0.0);
        let (lb, ub) = if var.kind == VariableKind::Binary {
            (var.lower.max(0.0), var.upper.min(1.0))
        } else {
            (var.lower, var.upper)
        };
        if !val.is_finite() {
            return f64::INFINITY;
        }
        if lb.is_finite() && val < lb {
            max_viol = max_viol.max(lb - val);
        }
        if ub.is_finite() && val > ub {
            max_viol = max_viol.max(val - ub);
        }
    }
    for constraint in milp.constraints {
        let mut lhs = 0.0_f64;
        for (name, &coeff) in &constraint.terms {
            lhs += coeff * solution.get(name).copied().unwrap_or(0.0);
        }
        if !lhs.is_finite() {
            return f64::INFINITY;
        }
        let viol = match constraint.sense {
            ConstraintSense::Le => (lhs - constraint.rhs).max(0.0),
            ConstraintSense::Ge => (constraint.rhs - lhs).max(0.0),
            ConstraintSense::Eq => (lhs - constraint.rhs).abs(),
        };
        max_viol = max_viol.max(viol);
    }
    max_viol
}
