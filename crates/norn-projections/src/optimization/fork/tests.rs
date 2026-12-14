use super::*;
use crate::optimization::{LinearProgram, solve_lp, solve_milp};
use norn_testkit::hegel::{Hegel, Settings, generators as gs};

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
fn check_fork_cold(base: &SolvedBasePlan, raw: &str) {
    let overlay = ov(raw).expect("ov");
    let fk = base.fork(&overlay).expect("fork");
    let eff = base.edited_problem(&base.compile_edits(&overlay).expect("eff"), &overlay);
    let cold = solve_milp(&eff, &SolverConfig::default()).expect("cold milp");
    let got = (fk.receipt.objective_value, fk.receipt.solution);
    assert_eq!(got, (cold.objective_value, cold.solution));
    assert!(fk.receipt.max_constraint_violation <= 1e-8);
}

#[test]
fn optimization_fork_slack_warm_basis_reopt_and_milp_infeasibility() -> Result<(), SolveError> {
    let (base, milp_base) = (base_of(BASE)?, base_of(MILP)?);
    assert_eq!(base.variable_indices("item-x"), Some([1].as_slice()));
    assert_eq!(base.constraint_indices("item-x"), Some([1].as_slice()));
    let slack1 = base.constraint_activities().get(1).map(|r| r.slack);
    assert!(slack1.is_some_and(|s| (s - 1.0).abs() <= 1e-9));
    assert_eq!(base.fork(&ov("{}")?)?.receipt, *base.receipt());
    assert!(
        base.fork(&ov(r#"{"maskedObjectIds":["unknown"]}"#)?)
            .is_err()
    );
    assert!(milp_base.sensitivity_patch().is_none());
    Hegel::new(|tc| {
        let int = |lo: i32, hi: i32| tc.draw(gs::integers::<i32>().min_value(lo).max_value(hi));
        let (buf, idle, xup, yw) = (int(9, 12), int(0, 7), int(8, 10), int(0, 2));
        let s_raw = format!(r#"{{"rhsOverrides":{{"buffer":{buf}.5,"idle":{idle}}},"boundOverrides":{{"x":{{"upper":{xup}}}}},"weightOverrides":{{"y":{yw}.5}}}}"#);
        let s_ov = ov(&s_raw).expect("slack");
        assert!(base.can_reuse_primal(&base.compile_edits(&s_ov).expect("edits"), &s_ov));
        let sf = base.fork(&s_ov).expect("slack fork");
        assert!(sf.receipt.total_simplex_iterations == 0 && sf.receipt.max_constraint_violation <= 1e-12);
        assert_eq!(sf.receipt.solution, base.receipt().solution);
        let want_idle: Vec<String> = (idle == 0).then(|| "idle".into()).into_iter().collect();
        assert_eq!(sf.diff.map(|d| d.newly_binding_constraints), Some(want_idle));
        let cap = int(0, 7);
        let c_raw = format!(r#"{{"extraConstraints":[{{"name":"cap","sense":"le","rhs":{cap},"terms":{{"x":1}}}}]}}"#);
        let c_ov = ov(&c_raw).expect("cap");
        let ce = base.compile_edits(&c_ov).expect("cap edits");
        let ed = base.edited_problem(&ce, &c_ov);
        let y_opt = 8_i32.saturating_sub(cap).min(7);
        let obj_opt = f64::from(cap.saturating_mul(3).saturating_add(y_opt));
        let warm = base.warm_solve(&ce, &ed).and_then(|o| o.objective_value);
        assert!(warm.is_some_and(|v| (v - obj_opt).abs() <= 1e-6));
        let cf = base.fork(&c_ov).expect("cap fork");
        let lp = LinearProgram { variables: ed.variables, constraints: ed.constraints, objective: ed.objective };
        let cold = solve_lp(&lp, &SolverConfig::default()).expect("cold lp");
        assert_eq!(cf.receipt.problem_sha256, lp.problem_sha256().expect("hash"));
        assert_eq!((cf.receipt.solution, cf.receipt.objective_value), (cold.solution, cold.objective_value));
        let diff = cf.diff.expect("diff");
        assert!((diff.objective_delta - (obj_opt - 24.0)).abs() <= 1e-6);
        let exp_ch = BTreeMap::from([("x".into(), vc(8.0, f64::from(cap))), ("y".into(), vc(0.0, f64::from(y_opt)))]);
        let mut exp_nb: Vec<String> = (cap <= 1).then(|| "idle".into()).into_iter().collect();
        exp_nb.push("cap".into());
        assert_eq!((diff.changed_variables, diff.newly_binding_constraints), (exp_ch, exp_nb));
        let (kind, val) = (int(0, 3), int(4, 12));
        let raw = match kind {
            0 => format!(r#"{{"rhsOverrides":{{"budget":{val}}}}}"#),
            1 => format!(r#"{{"weightOverrides":{{"y":{val}}}}}"#),
            2 => format!(r#"{{"boundOverrides":{{"x":{{"upper":{val}}}}}}}"#),
            _ => r#"{"maskedObjectIds":["item-x"]}"#.to_owned(),
        };
        check_fork_cold(&base, &raw);
        let (fk_x, lb) = (int(0, 7), int(9, 12));
        let f_ov = ov(&format!(r#"{{"boundOverrides":{{"x":{{"upper":{fk_x}.5}}}}}}"#)).expect("f");
        let frac = milp_base.fork(&f_ov).expect("frac");
        assert!(frac.receipt.solution.get("x").is_some_and(|v| (*v - f64::from(fk_x)).abs() <= 1e-9));
        let inf_raw = format!(r#"{{"extraConstraints":[{{"name":"min","sense":"ge","rhs":{lb},"terms":{{"x":1}}}}]}}"#);
        let inf = milp_base.fork(&ov(&inf_raw).expect("inf")).expect("infeasible");
        assert_eq!((inf.receipt.status, inf.diff), (SolveStatus::Infeasible, None));
    })
    .settings(Settings::new().test_cases(32))
    .run();
    Ok(())
}

#[test]
fn route_policy_and_tier0_sensitivity_patch_certify_basis_box() -> Result<(), SolveError> {
    crate::check_oracle(10..=18, |rhs| -> Result<(), SolveError> {
        use OptimizationRoutePolicy as R;
        let (t0, t1, t2) = (
            R::Tier0Sensitivity,
            R::Tier1WasmExact,
            R::Tier2ServerWithRelaxedPreview,
        );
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
        let err = || invalid("missing");
        let b = base_of(BASE)?;
        let p = b.sensitivity_patch().ok_or_else(err)?;
        let r0 = p.rows().first().ok_or_else(err)?;
        assert_eq!((r0.rhs_min, r0.rhs_max, r0.objective_rate), (0.0, 9.0, 3.0));
        let ev = b
            .evaluate_sensitivity_indexed(&[(0, 5.5)])
            .ok_or_else(err)?;
        assert_eq!(
            (ev.route, ev.objective_value, ev.objective_delta),
            (t0, 16.5, -7.5)
        );
        let fk = b.fork(&ov(r#"{"rhsOverrides":{"budget":5.5}}"#)?)?;
        assert_eq!(ev.solution_map(p), fk.receipt.solution);
        let slack_rhs = BTreeMap::from([("buffer".into(), 9.5), ("idle".into(), 0.0)]);
        let sev = b.evaluate_sensitivity(&slack_rhs).ok_or_else(err)?;
        assert!(sev.changed_variables.is_empty());
        assert_eq!(sev.newly_binding_constraints, vec!["idle".to_owned()]);
        let oob = BTreeMap::from([("budget".into(), f64::from(rhs))]);
        assert!(b.evaluate_sensitivity(&oob).is_none());
        let o5 = ov(r#"{"rhsOverrides":{"budget":5.5}}"#)?;
        let o10 = ov(r#"{"rhsOverrides":{"budget":10}}"#)?;
        assert_eq!(b.classify_route(&o5, None, DEFAULT_FRAME_BUDGET_MS), t0);
        assert_eq!(b.classify_route(&o10, None, DEFAULT_FRAME_BUDGET_MS), t1);
        let c = base_of(COUPLED)?;
        let cp = c.sensitivity_patch().ok_or_else(err)?;
        let both = c
            .evaluate_sensitivity_indexed(&[(0, 8.5), (1, 10.5)])
            .ok_or_else(err)?;
        let cf = c.fork(&ov(r#"{"rhsOverrides":{"c1":8.5,"c2":10.5}}"#)?)?;
        assert_eq!(both.solution_map(cp), cf.receipt.solution);
        assert!(
            c.evaluate_sensitivity_indexed(&[(0, 9.5), (1, 9.0)])
                .is_none()
        );
        Ok(())
    })
}
