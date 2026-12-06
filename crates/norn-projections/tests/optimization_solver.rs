use std::collections::BTreeMap;

use norn_projections::{
    CvarConstraint, CvarError, DecisionEconomicsInput, DecisionEconomicsPolicy as P,
    DecisionVariable as V, EconomicsPolicyKind, EconomicsRefusal, GoalObjectiveDecl,
    GoalProgramInput, LexicographicProblem, LexicographicStage, LinearConstraint as C,
    LinearObjective as O, LinearProgram, MilpProblem, ObjectiveSense, OptimizationDirection,
    OptimizationReceipt as R, PriorityTier as T, SOLVER_VERSION, SafetyFloorOverride, ScenarioDraw,
    SolveError, SolveStatus as S, SolverConfig, compile_optimization_problem,
    evaluate_cvar_certificate, expected_saa_objective, lower_cvar_into_lp,
    lower_spec_to_lexicographic, solve_lexicographic, solve_lp, solve_milp,
    solve_optimization_spec,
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

fn lex(variables: Vec<V>, stages: Vec<LexicographicStage>) -> LexicographicProblem {
    LexicographicProblem {
        variables,
        constraints: Vec::new(),
        stages,
    }
}

fn scen(id: String, core: f64, trend: f64, rhs: f64) -> ScenarioDraw {
    let coefficients = BTreeMap::from([("core".into(), core), ("trend".into(), trend)]);
    ScenarioDraw {
        scenario_id: id,
        probability: 0.1,
        coefficients,
        rhs,
    }
}

fn goal_obj(id: &str, goal: &str, m: &str, tier: T, hi: Option<i128>, w: u64) -> GoalObjectiveDecl {
    GoalObjectiveDecl {
        id: id.into(),
        goal_id: goal.into(),
        scope_owner: "org".into(),
        metric_expr: m.into(),
        direction: OptimizationDirection::Maximize,
        priority_tier: tier,
        target_value: None,
        bounds: norn_projections::optimization::MetricBounds {
            lower_bound: Some(0),
            upper_bound: hi,
            unit_code: None,
        },
        weight: w,
        epsilon_tolerance: Some(0),
    }
}

#[test]
fn shift_rostering_milp_finds_exact_optimal_binary_schedule() -> TestResult {
    let cfg = SolverConfig::default();
    let names = ["a_d", "a_n", "b_d", "b_n", "c_d", "c_n"];
    let vars = names.into_iter().map(V::binary).collect();
    let cons = vec![
        C::ge("day", [("a_d", 1.0), ("b_d", 1.0), ("c_d", 1.0)], 2.0),
        C::ge("night", [("a_n", 1.0), ("b_n", 1.0), ("c_n", 1.0)], 1.0),
        C::le("max_a", [("a_d", 1.0), ("a_n", 1.0)], 1.0),
        C::le("max_b", [("b_d", 1.0), ("b_n", 1.0)], 1.0),
        C::le("max_c", [("c_d", 1.0), ("c_n", 1.0)], 1.0),
    ];
    let costs = [100.0, 140.0, 120.0, 130.0, 110.0, 160.0];
    let obj = O::minimize(names.into_iter().zip(costs));
    let out = solve_milp(&milp(vars, cons, obj), &cfg)?;
    assert!(out.status == S::Optimal && out.max_constraint_violation <= 1e-8);
    close(out.objective_value.unwrap_or(-1.0), 340.0, "roster cost");
    for (k, exp) in [("a_d", 1.0), ("c_d", 1.0), ("b_n", 1.0), ("a_n", 0.0)] {
        close(val(&out.solution, k), exp, k);
    }

    let b = milp(
        vec![V::integer("x", 0.0, 2.0), V::integer("y", 0.0, 2.0)],
        vec![C::le("cap", [("x", 2.0), ("y", 2.0)], 5.0)],
        O::maximize([("x", 3.0), ("y", 2.0)]),
    );
    let b_out = solve_milp(&b, &cfg)?;
    assert!(b_out.status == S::Optimal && b_out.bnb_nodes_explored >= 2);
    close(b_out.objective_value.unwrap_or(-1.0), 6.0, "branch opt");
    Ok(())
}

#[test]
fn po_otb_budget_lp_enforces_exact_rockafellar_uryasev_cvar_cash_trough() -> TestResult {
    let mut scenarios: Vec<ScenarioDraw> = (0_u8..9_u8)
        .map(|i| scen(format!("s{i:02}"), 0.1, 0.2, 25.0))
        .collect();
    scenarios.push(scen("s09_recession".into(), 0.3, 1.5, 60.0));
    let saa = expected_saa_objective(&scenarios, ObjectiveSense::Minimize)?;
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
        scenarios,
    };
    let _aux = lower_cvar_into_lp(&mut prob, &cvar)?;
    let out = solve_lp(&prob, &SolverConfig::default())?;
    assert_eq!(out.status, S::Optimal);
    for (k, exp) in [("core", 75.0), ("trend", 25.0)] {
        close(val(&out.solution, k), exp, k);
    }
    close(out.objective_value.unwrap_or(-1.0), 33.75, "otb profit");

    let cert = evaluate_cvar_certificate(&cvar, &out.solution, 1e-6)?;
    assert!(cert.satisfied && cert.realized_cvar <= 1e-6 && cert.worst_scenario_loss <= 1e-6);

    let bad = CvarConstraint {
        scenarios: vec![scen("x".into(), 0.0, 0.0, 0.0)],
        ..cvar
    };
    let res = lower_cvar_into_lp(&mut prob, &bad);
    assert!(matches!(res, Err(CvarError::ProbabilitySumMismatch { .. })));
    Ok(())
}

#[test]
fn lexicographic_safety_floor_strictly_dominates_profit_and_bridges_goal_spec() -> TestResult {
    let objectives = [
        (
            "o.p",
            "g.ops",
            "dept.profit",
            T::OperationalTarget,
            None,
            1_000_000,
        ),
        (
            "o.c",
            "g.safe",
            "care.hours",
            T::SafetyHarmFloor,
            Some(60),
            1,
        ),
    ]
    .into_iter()
    .map(|(id, goal, metric, tier, cap, weight)| goal_obj(id, goal, metric, tier, cap, weight))
    .collect();
    let goal_tiers = BTreeMap::from([
        ("g.safe".into(), T::SafetyHarmFloor),
        ("g.ops".into(), T::OperationalTarget),
    ]);
    let input = GoalProgramInput {
        goal_tiers,
        objectives,
        ..Default::default()
    };
    let spec = compile_optimization_problem(&input)?;
    let shared = [("care.hours", 1.0), ("dept.profit", 1.0)];
    let extra = [C::le("cap", shared, 100.0)];
    let lex_p = lower_spec_to_lexicographic(&spec, &extra, &BTreeMap::new())?;
    let out = solve_optimization_spec(&spec, &extra, &BTreeMap::new(), &SolverConfig::default())?;
    let tiers: Vec<T> = out.stages.iter().map(|s| s.tier).collect();
    assert!(out.status == S::Optimal && tiers == [T::SafetyHarmFloor, T::OperationalTarget]);
    close(val(&out.solution, "care.hours"), 60.0, "care.hours");
    close(val(&out.solution, "dept.profit"), 40.0, "dept.profit");

    let rcpt = R::from_lexicographic_outcome(&lex_p, &out, None, Vec::new())?;
    assert_eq!(rcpt.stages.len(), 2);
    assert_eq!(rcpt.solver_version, SOLVER_VERSION);
    assert_eq!(rcpt.receipt_sha256.len(), 64);
    Ok(())
}

#[test]
fn asymmetric_economics_derives_thresholds_overrides_and_refuses_defaults() -> TestResult {
    close(
        P::bayes_binary("fraud", 10.0, 90.0, None)?.effective_value(),
        0.10,
        "p*",
    );
    close(
        P::newsvendor("sku", 80.0, 20.0, None)?.effective_value(),
        0.80,
        "q*",
    );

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
    close(
        P::newsvendor("oxygen", 80.0, 20.0, ch)?.effective_value(),
        0.99,
        "nv override",
    );

    let missing = DecisionEconomicsInput {
        decision_id: "unpriced".into(),
        binary_costs: norn_projections::optimization::BinaryDecisionCosts::default(),
        inventory_costs: norn_projections::optimization::InventoryDecisionCosts::default(),
        safety_floor: None,
    };
    let expected = Err(EconomicsRefusal::UndeclaredAsymmetricRisk {
        decision_id: "unpriced".into(),
    });
    assert_eq!(P::derive(&missing), expected);
    let ops = Some(floor(T::OperationalTarget, 0.01, "ops"));
    let bad = P::bayes_binary("bad", 10.0, 90.0, ops);
    assert!(matches!(
        bad,
        Err(EconomicsRefusal::InvalidSafetyFloorTier { .. })
    ));
    for v in [
        P::bayes_binary("huge", 1e308, 1e308, None)?.effective_value(),
        P::newsvendor("huge-nv", 1e308, 1e308, None)?.effective_value(),
    ] {
        close(v, 0.5, "huge costs");
    }
    Ok(())
}

#[test]
fn fail_closed_statuses_and_deterministic_receipt_commitments() -> TestResult {
    let cfg = SolverConfig::default();
    let x = vec![V::continuous("x", 0.0, 10.0)];
    let inf_c = vec![
        C::ge("lo", [("x", 1.0)], 6.0),
        C::le("hi", [("x", 1.0)], 2.0),
    ];
    let inf_out = solve_lp(&lp(x.clone(), inf_c, O::minimize([("x", 1.0)])), &cfg)?;
    assert!(inf_out.status == S::Infeasible && inf_out.solution.is_empty());

    let unb_v = vec![V::continuous("x", 0.0, f64::INFINITY)];
    let unb = lp(unb_v, Vec::new(), O::maximize([("x", 1.0)]));
    assert_eq!(solve_lp(&unb, &cfg)?.status, S::Unbounded);

    let prob = milp(
        vec![V::integer("x", 0.0, 3.0), V::integer("y", 0.0, 3.0)],
        vec![C::le("c", [("x", 2.0), ("y", 2.0)], 5.0)],
        O::maximize([("x", 3.0), ("y", 2.0)]),
    );
    let cfg_bnb = SolverConfig {
        max_bnb_nodes: 1,
        ..cfg
    };
    let exh = solve_milp(&prob, &cfg_bnb)?;
    assert!(exh.status == S::WorkBudgetExhausted && exh.solution.is_empty());

    let lp0 = lp(
        x,
        vec![C::le("c", [("x", 1.0)], 5.0)],
        O::maximize([("x", 1.0)]),
    );
    let cfg_it = SolverConfig {
        max_simplex_iterations: 0,
        ..cfg
    };
    assert_eq!(solve_lp(&lp0, &cfg_it)?.status, S::WorkBudgetExhausted);

    let (o1, o2) = (solve_milp(&prob, &cfg)?, solve_milp(&prob, &cfg)?);
    let (r1, r2) = (
        R::from_milp_outcome(&prob, &o1, None, Vec::new())?,
        R::from_milp_outcome(&prob, &o2, None, Vec::new())?,
    );
    assert_eq!(r1.to_canonical_json_bytes()?, r2.to_canonical_json_bytes()?);
    assert!(r1.optimality_gap == Some(0.0) && r1.max_constraint_violation <= 1e-8);

    let v1 = vec![V::continuous("x", 0.0, 1.0)];
    assert_eq!(
        solve_lexicographic(&lex(v1.clone(), Vec::new()), &cfg),
        Err(SolveError::EmptyStages)
    );
    let bad_int = SolverConfig {
        integrality_tolerance: 0.25,
        ..cfg
    };
    assert!(matches!(
        solve_milp(&prob, &bad_int),
        Err(SolveError::InvalidNumber(_))
    ));
    let st = LexicographicStage {
        tier: T::SafetyHarmFloor,
        label: "safety".into(),
        objective: O::maximize([("x", 1.0)]),
        epsilon_tolerance: 0.1,
    };
    assert!(matches!(
        solve_lexicographic(&lex(v1, vec![st]), &cfg),
        Err(SolveError::InvalidNumber(_))
    ));
    Ok(())
}
