use std::time::Instant;

use super::*;
use crate::optimization::{
    DecisionVariable as V, LinearObjective as O, LinearProgram, solve_lp, solve_milp,
};

const BASE: &str = r#"{"variables":[{"name":"y","upper":10},{"name":"x","upper":10}],"constraints":[{"name":"budget","sense":"le","rhs":8,"terms":{"x":1,"y":1}},{"name":"buffer","sense":"le","rhs":9,"terms":{"x":1}},{"name":"idle","sense":"le","rhs":7,"terms":{"y":1}}],"objective":{"sense":"max","terms":{"x":3,"y":1}},"objectVariables":{"item-x":["x"]},"objectConstraints":{"item-x":["buffer"]}}"#;
const MILP: &str = r#"{"kind":"milp","variables":[{"name":"y","upper":10},{"name":"x","kind":"integer","upper":10}],"constraints":[{"name":"budget","sense":"le","rhs":8,"terms":{"x":1,"y":1}},{"name":"buffer","sense":"le","rhs":9,"terms":{"x":1}},{"name":"idle","sense":"le","rhs":7,"terms":{"y":1}}],"objective":{"sense":"max","terms":{"x":3,"y":1}}}"#;
const COUPLED: &str = r#"{"variables":[{"name":"x","upper":10},{"name":"y","upper":10}],"constraints":[{"name":"c1","sense":"le","rhs":8,"terms":{"x":1,"y":1}},{"name":"c2","sense":"le","rhs":10,"terms":{"x":2,"y":1}}],"objective":{"sense":"max","terms":{"x":5,"y":3}}}"#;

fn j(raw: &str) -> Result<JsonValue, SolveError> {
    serde_json::from_str(raw).map_err(|e| invalid(e.to_string()))
}
fn base_of(raw: &str) -> Result<Arc<SolvedBasePlan>, SolveError> {
    BasePlanRequest::from_json(&j(raw)?)?.solve()
}
fn ov(raw: &str) -> Result<OptimizationForkOverlay, SolveError> {
    OptimizationForkOverlay::from_json(&j(raw)?)
}
fn vc(before: f64, after: f64) -> VariableChange {
    VariableChange { before, after }
}

#[test]
fn optimization_fork_slack_warm_basis_reopt_and_milp_infeasibility() -> Result<(), SolveError> {
    let b = base_of(BASE)?;
    assert_eq!(b.variable_indices("item-x"), Some([1].as_slice()));
    assert_eq!(b.constraint_indices("item-x"), Some([1].as_slice()));
    assert_eq!(b.constraint_activities().get(1).map(|r| r.slack), Some(1.0));

    let s_ov = ov(
        r#"{"rhsOverrides":{"buffer":9.5,"idle":0},"boundOverrides":{"x":{"upper":9}},"weightOverrides":{"y":1.5}}"#,
    )?;
    assert!(b.can_reuse_primal(&b.compile_edits(&s_ov)?, &s_ov));
    let sf = b.fork(&s_ov)?;
    assert_eq!(sf.receipt.total_simplex_iterations, 0);
    assert_eq!(sf.receipt.max_constraint_violation, 0.0);
    assert_eq!(sf.receipt.solution, b.receipt().solution);
    let nb = sf.diff.map(|d| d.newly_binding_constraints);
    assert_eq!(nb, Some(vec!["idle".to_owned()]));
    assert_eq!(b.fork(&ov("{}")?)?.receipt, *b.receipt());

    let c_ov = ov(r#"{"extraConstraints":[{"name":"cap","sense":"le","rhs":5,"terms":{"x":1}}]}"#)?;
    let ce = b.compile_edits(&c_ov)?;
    let ed = b.edited_problem(&ce, &c_ov);
    assert_eq!(
        b.warm_solve(&ce, &ed).and_then(|o| o.objective_value),
        Some(18.0)
    );
    let cf = b.fork(&c_ov)?;
    let lp = LinearProgram {
        variables: ed.variables,
        constraints: ed.constraints,
        objective: ed.objective,
    };
    let cold = solve_lp(&lp, &SolverConfig::default())?;
    assert_eq!(cf.receipt.problem_sha256, lp.problem_sha256()?);
    assert_eq!(cf.receipt.solution, cold.solution);
    assert_eq!(cf.receipt.objective_value, cold.objective_value);
    let diff = cf.diff.ok_or_else(|| invalid("diff"))?;
    assert_eq!(Some(diff.objective_delta), Some(-6.0));
    let exp_ch = BTreeMap::from([("x".into(), vc(8.0, 5.0)), ("y".into(), vc(0.0, 3.0))]);
    assert_eq!(diff.changed_variables, exp_ch);
    assert_eq!(diff.newly_binding_constraints, vec!["cap".to_owned()]);
    assert_eq!(b.receipt().objective_value, Some(24.0));

    for (raw, exp) in [
        (r#"{"rhsOverrides":{"budget":10}}"#, Some(28.0)),
        (r#"{"weightOverrides":{"y":5}}"#, Some(38.0)),
        (r#"{"maskedObjectIds":["item-x"]}"#, Some(7.0)),
        (r#"{"boundOverrides":{"x":{"upper":6}}}"#, Some(20.0)),
    ] {
        let o = ov(raw)?;
        let f = b.fork(&o)?;
        assert_eq!(f.receipt.objective_value, exp);
        let eff = b.edited_problem(&b.compile_edits(&o)?, &o);
        let cold_m = solve_milp(&eff, &SolverConfig::default())?;
        assert_eq!(f.receipt.solution, cold_m.solution);
        assert!(f.receipt.max_constraint_violation <= 1e-8);
    }
    let bad_mask = ov(r#"{"maskedObjectIds":["unknown"]}"#)?;
    assert!(b.fork(&bad_mask).is_err());

    let mb = base_of(MILP)?;
    assert!(mb.sensitivity_patch().is_none());
    let frac = mb.fork(&ov(r#"{"boundOverrides":{"x":{"upper":5.5}}}"#)?)?;
    assert_eq!(frac.receipt.solution.get("x"), Some(&5.0));
    let inf_ov =
        ov(r#"{"extraConstraints":[{"name":"min","sense":"ge","rhs":9,"terms":{"x":1}}]}"#)?;
    let inf = mb.fork(&inf_ov)?;
    assert_eq!(inf.receipt.status, SolveStatus::Infeasible);
    assert_eq!(inf.diff, None);
    Ok(())
}

#[test]
fn route_policy_and_tier0_sensitivity_patch_certify_basis_box() -> Result<(), SolveError> {
    use OptimizationRoutePolicy as R;
    let (t0, t1) = (R::Tier0Sensitivity, R::Tier1WasmExact);
    let t2 = R::Tier2ServerWithRelaxedPreview;
    for (n_vars, n_constraints, nnz, n_integer_vars, in_box, ms, exp) in [
        (5_000, 5_000, 99_000, 0, true, Some(99.0), t0),
        (2_000, 2_000, 25_000, 0, false, Some(20.0), t1),
        (2_001, 2_000, 25_000, 0, false, None, t2),
        (2_000, 2_001, 25_000, 0, false, None, t2),
        (2_000, 2_000, 25_001, 0, false, None, t2),
        (500, 800, 5_000, 30, false, Some(15.0), t1),
        (500, 800, 5_000, 31, false, None, t2),
        (501, 800, 5_000, 1, false, None, t2),
        (500, 800, 5_001, 1, false, None, t2),
        (10, 10, 20, 0, false, Some(20.1), t2),
    ] {
        let s = ProblemStructure {
            n_vars,
            n_constraints,
            nnz,
            n_integer_vars,
        };
        assert_eq!(R::classify(s, in_box, ms, DEFAULT_FRAME_BUDGET_MS), exp);
    }

    let b = base_of(BASE)?;
    let p = b.sensitivity_patch().ok_or_else(|| invalid("patch"))?;
    let r0 = p.rows().first().ok_or_else(|| invalid("row 0"))?;
    assert_eq!((r0.rhs_min, r0.rhs_max, r0.objective_rate), (0.0, 9.0, 3.0));
    let ev = b
        .evaluate_sensitivity_indexed(&[(0, 5.5)])
        .ok_or_else(|| invalid("t0"))?;
    assert_eq!(
        (ev.route, ev.objective_value, ev.objective_delta),
        (t0, 16.5, -7.5)
    );
    let fk = b.fork(&ov(r#"{"rhsOverrides":{"budget":5.5}}"#)?)?;
    assert_eq!(ev.solution_map(p), fk.receipt.solution);
    let slack_rhs = BTreeMap::from([("buffer".into(), 9.5), ("idle".into(), 0.0)]);
    let sev = b
        .evaluate_sensitivity(&slack_rhs)
        .ok_or_else(|| invalid("slack"))?;
    assert!(sev.changed_variables.is_empty());
    assert_eq!(sev.newly_binding_constraints, vec!["idle".to_owned()]);
    let oob = BTreeMap::from([("budget".into(), 10.0)]);
    assert!(b.evaluate_sensitivity(&oob).is_none());
    let o5 = ov(r#"{"rhsOverrides":{"budget":5.5}}"#)?;
    let o10 = ov(r#"{"rhsOverrides":{"budget":10}}"#)?;
    assert_eq!(b.classify_route(&o5, None, DEFAULT_FRAME_BUDGET_MS), t0);
    assert_eq!(b.classify_route(&o10, None, DEFAULT_FRAME_BUDGET_MS), t1);

    let c = base_of(COUPLED)?;
    let cp = c.sensitivity_patch().ok_or_else(|| invalid("coupled"))?;
    let both = c.evaluate_sensitivity_indexed(&[(0, 8.5), (1, 10.5)]);
    let both = both.ok_or_else(|| invalid("joint"))?;
    let cf = c.fork(&ov(r#"{"rhsOverrides":{"c1":8.5,"c2":10.5}}"#)?)?;
    assert_eq!(both.solution_map(cp), cf.receipt.solution);
    assert!(
        c.evaluate_sensitivity_indexed(&[(0, 9.5), (1, 9.0)])
            .is_none()
    );
    Ok(())
}

#[test]
#[allow(
    clippy::print_stdout,
    clippy::arithmetic_side_effects,
    reason = "benchmark timing and slider offsets"
)]
fn optimization_fork_benchmark_50_sliders_and_masks() -> Result<(), SolveError> {
    let (mut vars, mut cons) = (Vec::new(), Vec::new());
    let (mut weights, mut objects) = (BTreeMap::new(), OptimizationObjectBindings::default());
    for g in 0..12 {
        let (x, y) = (format!("primary-{g}"), format!("reserve-{g}"));
        vars.extend([V::continuous(&x, 0.0, 8.0), V::continuous(&y, 0.0, 8.0)]);
        cons.extend([
            LinearConstraint::le(format!("capacity-{g}"), [(&x, 1.0), (&y, 1.0)], 7.0),
            LinearConstraint::le(format!("reserve-cap-{g}"), [(&y, 1.0)], 6.0),
        ]);
        weights.extend([(x.clone(), 3.0), (y, 1.0)]);
        objects.variables.insert(format!("item-{g}"), vec![x]);
    }
    let t0 = Instant::now();
    let problem = MilpProblem {
        variables: vars,
        constraints: cons,
        objective: O::maximize(weights),
    };
    let base = SolvedBasePlan::solve(problem, false, &objects, SolverConfig::default())?;
    let base_time = t0.elapsed();
    let mut times = Vec::with_capacity(50);
    for step in 0..50 {
        let grp = step % 12;
        let overlay = if step % 2 == 0 {
            let rhs = 5.0 + f64::from(step) / 50.0;
            ov(&format!(
                r#"{{"rhsOverrides":{{"reserve-cap-{grp}":{rhs}}}}}"#
            ))?
        } else {
            ov(&format!(r#"{{"maskedObjectIds":["item-{grp}"]}}"#))?
        };
        let start = Instant::now();
        let receipt = std::hint::black_box(base.fork(&overlay)?).receipt;
        times.push(start.elapsed());
        assert!(receipt.status == SolveStatus::Optimal && receipt.max_constraint_violation <= 1e-8);
    }
    times.sort_unstable();
    let central = times.get(24..26).ok_or_else(|| invalid("sample"))?;
    let median = central.iter().sum::<std::time::Duration>() / 2;
    println!("optimization fork benchmark: base={base_time:?}, fork_median={median:?}, n=50");
    Ok(())
}
