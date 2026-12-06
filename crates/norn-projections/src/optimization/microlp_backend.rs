//! Pure-Rust `microlp` LP/MILP backend adapter with strict budget enforcement
//! and direct primal constraint residual verification (#206, #224).

use std::collections::BTreeMap;

use super::solver::{
    ConstraintSense, LinearObjective, MilpProblem, ObjectiveSense, SolveError, SolveOutcome,
    SolveStatus, SolverConfig, VariableKind, failed_outcome, normalize_float,
};

const ZERO_SNAP_TOL: f64 = 1e-13;

struct ValidatedRow {
    terms: Vec<(usize, f64)>,
    sense: ConstraintSense,
    rhs: f64,
}

struct ValidatedModel {
    bounds: Vec<(f64, f64)>,
    obj_coeffs: Vec<f64>,
    rows: Vec<ValidatedRow>,
    empty_infeasible: bool,
}

pub(super) fn solve_with_microlp(
    milp: &MilpProblem,
    config: &SolverConfig,
) -> Result<SolveOutcome, SolveError> {
    let validated = validate_model(milp, config.feasibility_tolerance)?;

    if validated.empty_infeasible {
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

    let (problem, handles) = build_microlp_problem(milp, &validated);
    let mut options = microlp::SolveOptions::default();
    options.int_tol = config.integrality_tolerance;
    options.mip_gap = 0.0;
    if has_integer {
        options.node_limit =
            Some(u64::try_from(config.max_bnb_nodes.saturating_sub(1)).unwrap_or(u64::MAX));
    }

    interpret_microlp_result(
        milp,
        config,
        &handles,
        has_integer,
        problem.solve_with(options),
    )
}

fn build_microlp_problem(
    milp: &MilpProblem,
    validated: &ValidatedModel,
) -> (
    microlp::Problem,
    Vec<(String, VariableKind, microlp::Variable)>,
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

    for row in &validated.rows {
        let expr: Vec<(microlp::Variable, f64)> = row
            .terms
            .iter()
            .filter_map(|&(idx, coeff)| handles.get(idx).map(|(_, _, handle)| (*handle, coeff)))
            .collect();
        let op = match row.sense {
            ConstraintSense::Le => microlp::ComparisonOp::Le,
            ConstraintSense::Ge => microlp::ComparisonOp::Ge,
            ConstraintSense::Eq => microlp::ComparisonOp::Eq,
        };
        problem.add_constraint(&expr, op, row.rhs);
    }

    (problem, handles)
}

fn interpret_microlp_result(
    milp: &MilpProblem,
    config: &SolverConfig,
    handles: &[(String, VariableKind, microlp::Variable)],
    has_integer: bool,
    result: Result<microlp::SolveOutcome, microlp::Error>,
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
            let objective_value = normalize_float(evaluate_objective(&milp.objective, &solution));
            let max_constraint_violation = normalize_float(compute_max_violation(milp, &solution));
            if max_constraint_violation > config.feasibility_tolerance.max(1e-6) {
                return Ok(failed_outcome(SolveStatus::Infeasible, iters, nodes));
            }
            Ok(SolveOutcome {
                status: SolveStatus::Optimal,
                objective_value: Some(objective_value),
                solution,
                optimality_gap: Some(0.0),
                max_constraint_violation,
                simplex_iterations: iters,
                bnb_nodes_explored: nodes,
            })
        }
    }
}

fn validate_model(milp: &MilpProblem, feas_tol: f64) -> Result<ValidatedModel, SolveError> {
    let mut name_to_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut bounds = Vec::with_capacity(milp.variables.len());
    let mut empty_infeasible = false;

    for var in &milp.variables {
        if var.name.trim().is_empty() || name_to_idx.contains_key(&var.name) {
            return Err(SolveError::DuplicateOrEmptyVariable(var.name.clone()));
        }
        if var.lower.is_nan() || var.upper.is_nan() {
            return Err(SolveError::InvalidNumber(format!(
                "variable `{}` has NaN bound",
                var.name
            )));
        }
        let (lb, ub) = match var.kind {
            VariableKind::Continuous => (var.lower, var.upper),
            VariableKind::Integer => (var.lower.ceil(), var.upper.floor()),
            VariableKind::Binary => (var.lower.max(0.0).ceil(), var.upper.min(1.0).floor()),
        };
        if lb > ub + feas_tol {
            empty_infeasible = true;
        }
        let clamped_ub = ub.max(lb);
        let idx = bounds.len();
        name_to_idx.insert(var.name.clone(), idx);
        bounds.push((lb, clamped_ub));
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

    let mut rows = Vec::with_capacity(milp.constraints.len());
    for constraint in &milp.constraints {
        if !constraint.rhs.is_finite() {
            return Err(SolveError::InvalidNumber(format!(
                "non-finite RHS on constraint `{}`",
                constraint.name
            )));
        }
        let mut terms = Vec::with_capacity(constraint.terms.len());
        for (name, &coeff) in &constraint.terms {
            if !coeff.is_finite() {
                return Err(SolveError::InvalidNumber(format!(
                    "non-finite coefficient on `{name}` in constraint `{}`",
                    constraint.name
                )));
            }
            let Some(&idx) = name_to_idx.get(name) else {
                return Err(SolveError::UnknownVariable(name.clone()));
            };
            if coeff.abs() > feas_tol * 1e-6 {
                terms.push((idx, coeff));
            }
        }
        if terms.is_empty() {
            let violated = match constraint.sense {
                ConstraintSense::Le => 0.0 > constraint.rhs + feas_tol,
                ConstraintSense::Ge => 0.0 < constraint.rhs - feas_tol,
                ConstraintSense::Eq => constraint.rhs.abs() > feas_tol,
            };
            if violated {
                empty_infeasible = true;
            }
            continue;
        }
        rows.push(ValidatedRow {
            terms,
            sense: constraint.sense,
            rhs: constraint.rhs,
        });
    }

    Ok(ValidatedModel {
        bounds,
        obj_coeffs,
        rows,
        empty_infeasible,
    })
}

fn evaluate_objective(objective: &LinearObjective, solution: &BTreeMap<String, f64>) -> f64 {
    let mut total = objective.constant;
    for (name, &coeff) in &objective.terms {
        let val = solution.get(name).copied().unwrap_or(0.0);
        total += coeff * val;
    }
    total
}

fn compute_max_violation(milp: &MilpProblem, solution: &BTreeMap<String, f64>) -> f64 {
    let mut max_viol = 0.0_f64;
    for var in &milp.variables {
        let val = solution.get(&var.name).copied().unwrap_or(0.0);
        let (lb, ub) = if var.kind == VariableKind::Binary {
            (var.lower.max(0.0), var.upper.min(1.0))
        } else {
            (var.lower, var.upper)
        };
        if lb.is_finite() && val < lb {
            max_viol = max_viol.max(lb - val);
        }
        if ub.is_finite() && val > ub {
            max_viol = max_viol.max(val - ub);
        }
    }
    for constraint in &milp.constraints {
        let mut lhs = 0.0_f64;
        for (name, &coeff) in &constraint.terms {
            lhs += coeff * solution.get(name).copied().unwrap_or(0.0);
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
