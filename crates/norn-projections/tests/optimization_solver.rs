use std::collections::BTreeMap;

use norn_projections as np;
use np::{
    CvarConstraint, CvarError, DecisionEconomicsPolicy as P, DecisionVariable as V,
    EconomicsPolicyKind, EconomicsRefusal, GoalProgramInput, LexicographicProblem,
    LexicographicStage, LinearConstraint as C, LinearObjective as O, LinearProgram, MilpProblem,
    ObjectiveSense, OptimizationReceipt as R, PriorityTier as T, SOLVER_VERSION,
    SafetyFloorOverride, ScenarioDraw, SolveError, SolveStatus as S, SolverConfig,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn close(a: f64, b: f64, label: &str) {
    assert!((a - b).abs() <= 1e-6, "{label}: {a} != {b}");
}
fn val(m: &BTreeMap<String, f64>, k: &str) -> f64 {
    m.get(k).copied().unwrap_or(-1.0)
}
fn floor(tier: T, enforced_value: f64, r: &str) -> SafetyFloorOverride {
    SafetyFloorOverride {
        tier,
        enforced_value,
        rationale: r.into(),
    }
}
fn lp(variables: Vec<V>, constraints: Vec<C>, objective: O) -> LinearProgram {
    LinearProgram {
        variables,
        constraints,
        objective,
    }
}
fn milp(variables: Vec<V>, constraints: Vec<C>, objective: O) -> MilpProblem {
    lp(variables, constraints, objective).into()
}
fn cfg_with(f: impl FnOnce(&mut SolverConfig)) -> SolverConfig {
    let mut cfg = SolverConfig::default();
    f(&mut cfg);
    cfg
}
fn scen(id: String, core: f64, trend: f64, rhs: f64) -> ScenarioDraw {
    ScenarioDraw {
        scenario_id: id,
        probability: 0.1,
        coefficients: BTreeMap::from([("core".into(), core), ("trend".into(), trend)]),
        rhs,
    }
}
#[test]
fn shift_rostering_milp_finds_exact_optimal_binary_schedule() -> TestResult {
    crate::check_oracle([1.0, 2.0, 4.0], |factor| -> TestResult {
        let cfg = SolverConfig::default();
        let names = ["a_d", "a_n", "b_d", "b_n", "c_d", "c_n"];
        let cons = vec![
            C::ge("day", [("a_d", 1.0), ("b_d", 1.0), ("c_d", 1.0)], 2.0),
            C::ge("night", [("a_n", 1.0), ("b_n", 1.0), ("c_n", 1.0)], 1.0),
            C::le("max_a", [("a_d", 1.0), ("a_n", 1.0)], 1.0),
            C::le("max_b", [("b_d", 1.0), ("b_n", 1.0)], 1.0),
            C::le("max_c", [("c_d", 1.0), ("c_n", 1.0)], 1.0),
        ];
        let costs = [100.0, 140.0, 120.0, 130.0, 110.0, 160.0];
        let vars = names.into_iter().map(V::binary).collect();
        let out = np::solve_milp(
            &milp(
                vars,
                cons,
                O::minimize(names.into_iter().zip(costs.map(|v| v * factor))),
            ),
            &cfg,
        )?;
        assert!(out.status == S::Optimal && out.max_constraint_violation <= 1e-8);
        close(
            out.objective_value.unwrap_or(-1.0),
            340.0 * factor,
            "roster",
        );
        for (k, exp) in [("a_d", 1.0), ("c_d", 1.0), ("b_n", 1.0), ("a_n", 0.0)] {
            close(val(&out.solution, k), exp, k);
        }
        let b = milp(
            vec![V::integer("x", 0.0, 2.0), V::integer("y", 0.0, 2.0)],
            vec![C::le("cap", [("x", 2.0), ("y", 2.0)], 5.0)],
            O::maximize([("x", 3.0), ("y", 2.0)]),
        );
        let b_out = np::solve_milp(&b, &cfg)?;
        assert!(b_out.status == S::Optimal && b_out.bnb_nodes_explored >= 2);
        close(b_out.objective_value.unwrap_or(-1.0), 6.0, "branch");
        Ok(())
    })?;
    Ok(())
}
#[test]
fn po_otb_budget_lp_enforces_exact_rockafellar_uryasev_cvar_cash_trough() -> TestResult {
    crate::check_oracle(0..10, |shift| -> TestResult {
        let mut sc: Vec<_> = (0_u8..9)
            .map(|i| scen(format!("s{i:02}"), 0.1, 0.2, 25.0))
            .collect();
        sc.push(scen("s09_recession".into(), 0.3, 1.5, 60.0));
        sc.rotate_left(shift);
        let saa = np::expected_saa_objective(&sc, ObjectiveSense::Minimize)?;
        close(val(&saa.terms, "trend"), 0.33, "saa trend");
        let mut prob = lp(
            vec![
                V::continuous("core", 0.0, f64::INFINITY),
                V::continuous("trend", 0.0, f64::INFINITY),
            ],
            vec![C::le("otb_budget", [("core", 1.0), ("trend", 1.0)], 100.0)],
            O::maximize([("core", 0.25), ("trend", 0.60)]),
        );
        let cvar = CvarConstraint {
            name: "cash_trough".into(),
            alpha_bps: 9000,
            max_tail_loss: 0.0,
            scenarios: sc,
        };
        let _aux = np::lower_cvar_into_lp(&mut prob, &cvar)?;
        let out = np::solve_lp(&prob, &SolverConfig::default())?;
        assert_eq!(out.status, S::Optimal);
        for (k, exp) in [("core", 75.0), ("trend", 25.0)] {
            close(val(&out.solution, k), exp, k);
        }
        close(out.objective_value.unwrap_or(-1.0), 33.75, "otb");
        let cert = np::evaluate_cvar_certificate(&cvar, &out.solution, 1e-6)?;
        assert!(cert.satisfied && cert.realized_cvar <= 1e-6 && cert.worst_scenario_loss <= 1e-6);
        let bad = CvarConstraint {
            scenarios: vec![scen("x".into(), 0.0, 0.0, 0.0)],
            ..cvar
        };
        let err = np::lower_cvar_into_lp(&mut prob, &bad);
        assert!(matches!(err, Err(CvarError::ProbabilitySumMismatch { .. })));
        Ok(())
    })?;
    Ok(())
}
#[test]
fn lexicographic_safety_floor_strictly_dominates_profit_and_bridges_goal_spec() -> TestResult {
    crate::check_oracle([70.0, 80.0, 90.0, 100.0], |cap| -> TestResult {
        let raw = r#"{"goalTiers":{"g.safe":"safety_harm_floor","g.ops":"operational_target"},"objectives":[{"id":"o.p","goalId":"g.ops","scopeOwner":"org","metricExpr":"dept.profit","direction":"maximize","priorityTier":"operational_target","lowerBound":0,"weight":1000000,"epsilonTolerance":0},{"id":"o.c","goalId":"g.safe","scopeOwner":"org","metricExpr":"care.hours","direction":"maximize","priorityTier":"safety_harm_floor","lowerBound":0,"upperBound":60,"weight":1,"epsilonTolerance":0}],"constraints":[],"contributions":[]}"#;
        let input = GoalProgramInput::from_lowered_json(&serde_json::from_str(raw)?)?;
        let spec = np::compile_optimization_problem(&input)?;
        let extra = [C::le(
            "cap",
            [("care.hours", 1.0), ("dept.profit", 1.0)],
            cap,
        )];
        let empty = BTreeMap::new();
        let lex_p = np::lower_spec_to_lexicographic(&spec, &extra, &empty)?;
        let out = np::solve_optimization_spec(&spec, &extra, &empty, &SolverConfig::default())?;
        let tiers: Vec<T> = out.stages.iter().map(|s| s.tier).collect();
        assert!(out.status == S::Optimal && tiers == [T::SafetyHarmFloor, T::OperationalTarget]);
        close(val(&out.solution, "care.hours"), 60.0, "care");
        close(val(&out.solution, "dept.profit"), cap - 60.0, "profit");
        let r = R::from_lexicographic_outcome(&lex_p, &out, None, Vec::new())?;
        assert_eq!(r.stages.len(), 2);
        assert_eq!(r.solver_version, SOLVER_VERSION);
        assert_eq!(r.receipt_sha256.len(), 64);
        Ok(())
    })?;
    Ok(())
}
#[test]
fn asymmetric_economics_derives_thresholds_overrides_and_refuses_defaults() -> TestResult {
    let b1 = P::bayes_binary("fraud", 10.0, 90.0, None)?;
    let n1 = P::newsvendor("sku", 80.0, 20.0, None)?;
    close(b1.effective_value(), 0.10, "p*");
    close(n1.effective_value(), 0.80, "q*");
    let sf = Some(floor(T::SafetyHarmFloor, 0.02, "clinical"));
    let ov = P::bayes_binary("sepsis", 10.0, 90.0, sf)?;
    assert!(matches!(
        ov.kind,
        EconomicsPolicyKind::LexicographicSafetyFloor {
            tier: T::SafetyHarmFloor,
            overrides_expected_cost_value: Some(_),
            ..
        }
    ));
    close(ov.effective_value(), 0.02, "bayes override");
    let ch = Some(floor(T::ConstitutionalHard, 0.99, "life"));
    let nv_ov = P::newsvendor("oxygen", 80.0, 20.0, ch)?;
    close(nv_ov.effective_value(), 0.99, "nv override");
    let missing = np::DecisionEconomicsInput {
        decision_id: "unpriced".into(),
        binary_costs: np::optimization::BinaryDecisionCosts::default(),
        inventory_costs: np::optimization::InventoryDecisionCosts::default(),
        safety_floor: None,
    };
    let exp = Err(EconomicsRefusal::UndeclaredAsymmetricRisk {
        decision_id: "unpriced".into(),
    });
    assert_eq!(P::derive(&missing), exp);
    let ops = Some(floor(T::OperationalTarget, 0.01, "ops"));
    let bad = P::bayes_binary("bad", 10.0, 90.0, ops);
    assert!(matches!(
        bad,
        Err(EconomicsRefusal::InvalidSafetyFloorTier { .. })
    ));
    crate::check_property(
        [
            P::bayes_binary("huge", 1e308, 1e308, None)?.effective_value(),
            P::newsvendor("huge-nv", 1e308, 1e308, None)?.effective_value(),
        ],
        |v| {
            close(v, 0.5, "huge");
        },
    );
    Ok(())
}
#[test]
fn fail_closed_statuses_and_deterministic_receipt_commitments() -> TestResult {
    crate::check_oracle([10.0, 20.0, 30.0], |upper| -> TestResult {
        let cfg = SolverConfig::default();
        let x = vec![V::continuous("x", 0.0, upper)];
        let inf_c = vec![
            C::ge("lo", [("x", 1.0)], 6.0),
            C::le("hi", [("x", 1.0)], 2.0),
        ];
        let inf_out = np::solve_lp(&lp(x.clone(), inf_c, O::minimize([("x", 1.0)])), &cfg)?;
        assert!(inf_out.status == S::Infeasible && inf_out.solution.is_empty());
        let unb_v = vec![V::continuous("x", 0.0, f64::INFINITY)];
        let unb = lp(unb_v, Vec::new(), O::maximize([("x", 1.0)]));
        assert_eq!(np::solve_lp(&unb, &cfg)?.status, S::Unbounded);
        let prob = milp(
            vec![V::integer("x", 0.0, 3.0), V::integer("y", 0.0, 3.0)],
            vec![C::le("c", [("x", 2.0), ("y", 2.0)], 5.0)],
            O::maximize([("x", 3.0), ("y", 2.0)]),
        );
        let exh = np::solve_milp(&prob, &cfg_with(|c| c.max_bnb_nodes = 1))?;
        assert!(exh.status == S::WorkBudgetExhausted && exh.solution.is_empty());
        let lp0 = lp(
            x,
            vec![C::le("c", [("x", 1.0)], 5.0)],
            O::maximize([("x", 1.0)]),
        );
        let it0 = cfg_with(|c| c.max_simplex_iterations = 0);
        assert_eq!(np::solve_lp(&lp0, &it0)?.status, S::WorkBudgetExhausted);
        let (o1, o2) = (np::solve_milp(&prob, &cfg)?, np::solve_milp(&prob, &cfg)?);
        let r1 = R::from_milp_outcome(&prob, &o1, None, Vec::new())?;
        let r2 = R::from_milp_outcome(&prob, &o2, None, Vec::new())?;
        assert_eq!(r1.to_canonical_json_bytes()?, r2.to_canonical_json_bytes()?);
        assert!(r1.optimality_gap == Some(0.0) && r1.max_constraint_violation <= 1e-8);
        let lex = |stages| LexicographicProblem {
            variables: vec![V::continuous("x", 0.0, 1.0)],
            constraints: Vec::new(),
            stages,
        };
        assert_eq!(
            np::solve_lexicographic(&lex(Vec::new()), &cfg),
            Err(SolveError::EmptyStages)
        );
        let bad_i = np::solve_milp(&prob, &cfg_with(|c| c.integrality_tolerance = 0.25));
        assert!(matches!(bad_i, Err(SolveError::InvalidNumber(_))));
        let st = LexicographicStage {
            tier: T::SafetyHarmFloor,
            label: "safety".into(),
            objective: O::maximize([("x", 1.0)]),
            epsilon_tolerance: 0.1,
        };
        let bad_l = np::solve_lexicographic(&lex(vec![st]), &cfg);
        assert!(matches!(bad_l, Err(SolveError::InvalidNumber(_))));
        Ok(())
    })?;
    Ok(())
}
