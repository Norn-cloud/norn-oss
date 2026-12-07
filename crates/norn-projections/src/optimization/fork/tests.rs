use std::time::Instant;

use super::*;
use crate::optimization::{DecisionVariable, LinearObjective, LinearProgram, solve_lp, solve_milp};

fn plan() -> MilpProblem {
    MilpProblem {
        variables: vec![
            DecisionVariable::continuous("y", 0.0, 10.0),
            DecisionVariable::continuous("x", 0.0, 10.0),
        ],
        constraints: vec![
            LinearConstraint::le("budget", [("x", 1.0), ("y", 1.0)], 8.0),
            LinearConstraint::le("buffer", [("x", 1.0)], 9.0),
            LinearConstraint::le("idle", [("y", 1.0)], 7.0),
        ],
        objective: LinearObjective::maximize([("x", 3.0), ("y", 1.0)]),
    }
}

fn base() -> Result<Arc<SolvedBasePlan>, SolveError> {
    let objects = OptimizationObjectBindings {
        variables: BTreeMap::from([("item-x".to_owned(), vec!["x".to_owned()])]),
        constraints: BTreeMap::from([("item-x".to_owned(), vec!["buffer".to_owned()])]),
    };
    SolvedBasePlan::solve(plan(), false, &objects, SolverConfig::default())
}

#[test]
fn optimization_fork_slack_edits_require_no_pivots() -> Result<(), SolveError> {
    let base = base()?;
    assert_eq!(base.variable_indices("item-x"), Some([1].as_slice()));
    assert_eq!(base.constraint_indices("item-x"), Some([1].as_slice()));
    assert_eq!(
        base.constraint_activities().get(1).map(|row| row.slack),
        Some(1.0)
    );
    let overlay = OptimizationForkOverlay {
        rhs_overrides: BTreeMap::from([("buffer".to_owned(), 9.5), ("idle".to_owned(), 0.0)]),
        bound_overrides: BTreeMap::from([(
            "x".to_owned(),
            BoundOverride {
                lower: None,
                upper: Some(9.0),
            },
        )]),
        weight_overrides: BTreeMap::from([("y".to_owned(), 1.5)]),
        ..OptimizationForkOverlay::default()
    };
    let edits = base.compile_edits(&overlay)?;
    assert!(base.can_reuse_primal(&edits, &overlay));
    let fork = base.fork(&overlay)?;
    assert_eq!(fork.receipt.total_simplex_iterations, 0);
    assert_eq!(fork.receipt.solution, base.receipt().solution);
    assert_eq!(fork.receipt.max_constraint_violation, 0.0);
    assert_eq!(
        fork.diff.map(|diff| diff.newly_binding_constraints),
        Some(vec!["idle".to_owned()])
    );
    assert_eq!(
        base.fork(&OptimizationForkOverlay::default())?.receipt,
        *base.receipt()
    );
    Ok(())
}

#[test]
fn optimization_fork_repairs_added_constraint_from_base_basis() -> Result<(), SolveError> {
    let base = base()?;
    let overlay = OptimizationForkOverlay {
        extra_constraints: vec![LinearConstraint::le("cap", [("x", 1.0)], 5.0)],
        ..OptimizationForkOverlay::default()
    };
    let edits = base.compile_edits(&overlay)?;
    let edited = base.edited_problem(&edits, &overlay);
    let warm = base.warm_solve(&edits, &edited);
    assert_eq!(warm.and_then(|outcome| outcome.objective_value), Some(18.0));

    let fork = base.fork(&overlay)?;
    let lp = LinearProgram {
        variables: edited.variables,
        constraints: edited.constraints,
        objective: edited.objective,
    };
    let cold = solve_lp(&lp, &SolverConfig::default())?;
    assert_eq!(fork.receipt.problem_sha256, lp.problem_sha256()?);
    assert_eq!(fork.receipt.solution, cold.solution);
    assert_eq!(fork.receipt.objective_value, cold.objective_value);
    assert_eq!(
        fork.diff,
        Some(OptimizationForkDiff {
            objective_delta: -6.0,
            changed_variables: BTreeMap::from([
                (
                    "x".to_owned(),
                    VariableChange {
                        before: 8.0,
                        after: 5.0
                    }
                ),
                (
                    "y".to_owned(),
                    VariableChange {
                        before: 0.0,
                        after: 3.0
                    }
                ),
            ]),
            newly_binding_constraints: vec!["cap".to_owned()],
        })
    );
    assert_eq!(base.receipt().objective_value, Some(24.0));
    Ok(())
}

#[test]
fn optimization_fork_reoptimizes_relaxations_weights_and_scope() -> Result<(), SolveError> {
    let base = base()?;
    for (overlay, expected) in [
        (
            OptimizationForkOverlay {
                rhs_overrides: BTreeMap::from([("budget".to_owned(), 10.0)]),
                ..OptimizationForkOverlay::default()
            },
            Some(28.0),
        ),
        (
            OptimizationForkOverlay {
                weight_overrides: BTreeMap::from([("y".to_owned(), 5.0)]),
                ..OptimizationForkOverlay::default()
            },
            Some(38.0),
        ),
        (
            OptimizationForkOverlay {
                masked_object_ids: BTreeSet::from(["item-x".to_owned()]),
                ..OptimizationForkOverlay::default()
            },
            Some(7.0),
        ),
        (
            OptimizationForkOverlay {
                bound_overrides: BTreeMap::from([(
                    "x".to_owned(),
                    BoundOverride {
                        lower: None,
                        upper: Some(6.0),
                    },
                )]),
                ..OptimizationForkOverlay::default()
            },
            Some(20.0),
        ),
    ] {
        let fork = base.fork(&overlay)?;
        assert_eq!(fork.receipt.objective_value, expected);
        let edits = base.compile_edits(&overlay)?;
        let effective = base.edited_problem(&edits, &overlay);
        let cold = solve_milp(&effective, &SolverConfig::default())?;
        assert_eq!(fork.receipt.solution, cold.solution);
        assert!(fork.receipt.max_constraint_violation <= 1e-8);
    }
    assert!(
        base.fork(&OptimizationForkOverlay {
            masked_object_ids: BTreeSet::from(["unknown".to_owned()]),
            ..OptimizationForkOverlay::default()
        })
        .is_err()
    );
    Ok(())
}

#[test]
fn optimization_fork_checks_integer_domain_and_infeasibility() -> Result<(), SolveError> {
    let mut problem = plan();
    if let Some(x) = problem.variables.get_mut(1) {
        x.kind = VariableKind::Integer;
    }
    let base = SolvedBasePlan::solve(
        problem,
        true,
        &OptimizationObjectBindings::default(),
        SolverConfig::default(),
    )?;
    let fractional = OptimizationForkOverlay {
        bound_overrides: BTreeMap::from([(
            "x".to_owned(),
            BoundOverride {
                lower: None,
                upper: Some(5.5),
            },
        )]),
        ..OptimizationForkOverlay::default()
    };
    assert_eq!(
        base.fork(&fractional)?.receipt.solution.get("x"),
        Some(&5.0)
    );
    let infeasible = OptimizationForkOverlay {
        extra_constraints: vec![LinearConstraint::ge("minimum", [("x", 1.0)], 9.0)],
        ..OptimizationForkOverlay::default()
    };
    let fork = base.fork(&infeasible)?;
    assert_eq!(fork.receipt.status, SolveStatus::Infeasible);
    assert_eq!(fork.diff, None);
    Ok(())
}

#[test]
#[allow(
    clippy::print_stdout,
    clippy::arithmetic_side_effects,
    reason = "the benchmark reports measured time and generates numeric slider positions"
)]
fn optimization_fork_benchmark_50_sliders_and_masks() -> Result<(), SolveError> {
    let mut variables = Vec::new();
    let mut constraints = Vec::new();
    let mut weights = BTreeMap::new();
    let mut objects = OptimizationObjectBindings::default();
    for group in 0..12 {
        let x = format!("primary-{group}");
        let y = format!("reserve-{group}");
        variables.push(DecisionVariable::continuous(&x, 0.0, 8.0));
        variables.push(DecisionVariable::continuous(&y, 0.0, 8.0));
        constraints.push(LinearConstraint::le(
            format!("capacity-{group}"),
            [(&x, 1.0), (&y, 1.0)],
            7.0,
        ));
        constraints.push(LinearConstraint::le(
            format!("reserve-cap-{group}"),
            [(&y, 1.0)],
            6.0,
        ));
        weights.insert(x.clone(), 3.0);
        weights.insert(y, 1.0);
        objects.variables.insert(format!("item-{group}"), vec![x]);
    }
    let started = Instant::now();
    let base = SolvedBasePlan::solve(
        MilpProblem {
            variables,
            constraints,
            objective: LinearObjective::maximize(weights),
        },
        false,
        &objects,
        SolverConfig::default(),
    )?;
    let base_time = started.elapsed();
    let mut times = Vec::with_capacity(50);
    for slider in 0..50 {
        let group = slider % 12;
        let overlay = if slider % 2 == 0 {
            OptimizationForkOverlay {
                rhs_overrides: BTreeMap::from([(
                    format!("reserve-cap-{group}"),
                    5.0 + f64::from(slider) / 50.0,
                )]),
                ..OptimizationForkOverlay::default()
            }
        } else {
            OptimizationForkOverlay {
                masked_object_ids: BTreeSet::from([format!("item-{group}")]),
                ..OptimizationForkOverlay::default()
            }
        };
        let started = Instant::now();
        let receipt = std::hint::black_box(base.fork(&overlay)?).receipt;
        times.push(started.elapsed());
        assert_eq!(receipt.status, SolveStatus::Optimal);
        assert!(receipt.max_constraint_violation <= 1e-8);
    }
    times.sort_unstable();
    let central = times
        .get(24..26)
        .ok_or_else(|| invalid("incomplete benchmark sample"))?;
    let median = central.iter().sum::<std::time::Duration>() / 2;
    println!("optimization fork benchmark: base={base_time:?}, fork_median={median:?}, n=50");
    Ok(())
}
