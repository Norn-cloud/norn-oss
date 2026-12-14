use std::collections::BTreeMap;

use norn_projections as np;
use norn_testkit::hegel::{TestCase, generators as gs};
use np::optimization::{BinaryDecisionCosts as BC, InventoryDecisionCosts as IC};
use np::{
    CvarConstraint, CvarError, DecisionEconomicsInput as DEI, DecisionEconomicsPolicy as P,
    DecisionVariable as V, EconomicsPolicyKind as EK, EconomicsRefusal as ER, GoalProgramInput,
    LexicographicProblem, LexicographicStage, LinearConstraint as C, LinearObjective as O,
    LinearProgram, MilpProblem, ObjectiveSense, OptimizationReceipt as R, PriorityTier as T,
    SOLVER_VERSION, SafetyFloorOverride as Sfo, ScenarioDraw, SolveError, SolveStatus as S,
    SolverConfig,
};

use crate::{TestResult, int};
use T::{
    ConstitutionalHard as Ch, LegalNormative as Ln, OperationalTarget as Ot, SafetyHarmFloor as Sf,
    StrategicMission as Sm,
};
const TIERS: [T; 5] = [Ch, Sf, Ln, Sm, Ot];
fn close(a: f64, b: f64, label: &str) {
    assert!((a - b).abs() <= 1e-6, "{label}: {a} != {b}");
}
fn val(m: &BTreeMap<String, f64>, k: &str) -> f64 {
    m.get(k).copied().unwrap_or(-1.0)
}
fn lp(variables: Vec<V>, constraints: Vec<C>, objective: O) -> LinearProgram {
    LinearProgram {
        variables,
        constraints,
        objective,
    }
}
fn cfg_with(f: impl FnOnce(&mut SolverConfig)) -> SolverConfig {
    let mut cfg = SolverConfig::default();
    f(&mut cfg);
    cfg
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
#[test]
fn shift_rostering_milp_finds_exact_optimal_binary_schedule() {
    let names = ["a_d", "a_n", "b_d", "b_n", "c_d", "c_n"];
    crate::hegel(32, |tc| {
        let mk = |_: usize| [0, 1].map(|_| f64::from(int(&tc, 1, 200)));
        let costs: Vec<[f64; 2]> = (0..3).map(mk).collect();
        let (day, night) = (int(&tc, 0, 3).unsigned_abs(), int(&tc, 0, 3).unsigned_abs());
        let (df, nf) = (f64::from(day), f64::from(night));
        let cons = vec![
            C::ge("day", [("a_d", 1.0), ("b_d", 1.0), ("c_d", 1.0)], df),
            C::ge("night", [("a_n", 1.0), ("b_n", 1.0), ("c_n", 1.0)], nf),
            C::le("max_a", [("a_d", 1.0), ("a_n", 1.0)], 1.0),
            C::le("max_b", [("b_d", 1.0), ("b_n", 1.0)], 1.0),
            C::le("max_c", [("c_d", 1.0), ("c_n", 1.0)], 1.0),
        ];
        let obj = O::minimize(names.into_iter().zip(costs.iter().flatten().copied()));
        let vars = names.into_iter().map(V::binary).collect();
        let prob: MilpProblem = lp(vars, cons, obj).into();
        let out = np::solve_milp(&prob, &SolverConfig::default()).expect("roster");
        let plans = (0..3).flat_map(|a| (0..3).flat_map(move |b| [0, 1, 2].map(|c| [a, b, c])));
        let mut best = f64::INFINITY;
        let price = |(&sh, cs): (&usize, &[f64; 2])| [0.0, cs[0], cs[1]][sh];
        for plan in plans {
            let cnt = |sh: usize| {
                u32::try_from(plan.iter().filter(|s| **s == sh).count()).expect("count")
            };
            let cost: f64 = plan.iter().zip(&costs).map(price).sum();
            if cnt(1) >= day && cnt(2) >= night {
                best = best.min(cost);
            }
        }
        if best.is_finite() {
            assert!(out.status == S::Optimal && out.max_constraint_violation <= 1e-8);
            close(out.objective_value.expect("objective"), best, "roster");
        } else {
            assert!(out.status == S::Infeasible && out.objective_value.is_none());
        }
    });
}
#[test]
fn po_otb_budget_lp_enforces_exact_rockafellar_uryasev_cvar_cash_trough() -> TestResult {
    crate::check_oracle(0..10, |shift| -> TestResult {
        let mk = |i: u8| scen(format!("s{i:02}"), 0.1, 0.2, 25.0);
        let mut sc: Vec<_> = (0_u8..9).map(mk).collect();
        sc.push(scen("s09_recession".into(), 0.3, 1.5, 60.0));
        sc.rotate_left(shift);
        let saa = np::expected_saa_objective(&sc, ObjectiveSense::Minimize)?;
        close(val(&saa.terms, "trend"), 0.33, "saa trend");
        let vars = ["core", "trend"]
            .map(|k| V::continuous(k, 0.0, f64::INFINITY))
            .into();
        let cons = vec![C::le("otb_budget", [("core", 1.0), ("trend", 1.0)], 100.0)];
        let mut prob = lp(vars, cons, O::maximize([("core", 0.25), ("trend", 0.60)]));
        let cvar = CvarConstraint {
            name: "cash_trough".into(),
            alpha_bps: 9000,
            max_tail_loss: 0.0,
            scenarios: sc,
        };
        let _aux = np::lower_cvar_into_lp(&mut prob, &cvar)?;
        let out = np::solve_lp(&prob, &SolverConfig::default())?;
        assert_eq!(out.status, S::Optimal);
        close(val(&out.solution, "core"), 75.0, "core");
        close(val(&out.solution, "trend"), 25.0, "trend");
        close(out.objective_value.unwrap_or(-1.0), 33.75, "otb");
        let cert = np::evaluate_cvar_certificate(&cvar, &out.solution, 1e-6)?;
        assert!(cert.satisfied && cert.realized_cvar <= 1e-6 && cert.worst_scenario_loss <= 1e-6);
        let mut bad = cvar;
        bad.scenarios = vec![scen("x".into(), 0.0, 0.0, 0.0)];
        let err = np::lower_cvar_into_lp(&mut prob, &bad);
        assert!(matches!(err, Err(CvarError::ProbabilitySumMismatch { .. })));
        Ok(())
    })
}
#[test]
fn lexicographic_safety_floor_strictly_dominates_profit_and_bridges_goal_spec() {
    let raw = r#"{"goalTiers":{"g.safe":"safety_harm_floor","g.ops":"operational_target"},"objectives":[{"id":"o.p","goalId":"g.ops","scopeOwner":"org","metricExpr":"dept.profit","direction":"maximize","priorityTier":"operational_target","lowerBound":0,"weight":1000000,"epsilonTolerance":0},{"id":"o.c","goalId":"g.safe","scopeOwner":"org","metricExpr":"care.hours","direction":"maximize","priorityTier":"safety_harm_floor","lowerBound":0,"upperBound":60,"weight":1,"epsilonTolerance":0}],"constraints":[],"contributions":[]}"#;
    let goals: serde_json::Value = serde_json::from_str(raw).expect("goals");
    crate::hegel(32, |tc| {
        let (cap, upper) = (int(&tc, 0, 200), int(&tc, 1, 100));
        let mut goals = goals.clone();
        goals["objectives"][1]["upperBound"] = upper.into();
        let goals_json: norn_ir::JsonValue = serde_json::from_value(goals).expect("json value");
        let input = GoalProgramInput::from_lowered_json(&goals_json).expect("goal program");
        let spec = np::compile_optimization_problem(&input).expect("spec");
        let terms = [("care.hours", 1.0), ("dept.profit", 1.0)];
        let extra = [C::le("cap", terms, f64::from(cap))];
        let (empty, cfg) = (BTreeMap::new(), SolverConfig::default());
        let lex_p = np::lower_spec_to_lexicographic(&spec, &extra, &empty).expect("lexicographic");
        let out = np::solve_optimization_spec(&spec, &extra, &empty, &cfg).expect("solve");
        let tiers: Vec<T> = out.stages.iter().map(|s| s.tier).collect();
        assert!(out.status == S::Optimal && tiers == [T::SafetyHarmFloor, T::OperationalTarget]);
        let (care, profit) = (upper.min(cap), cap.saturating_sub(upper.min(cap)));
        close(val(&out.solution, "care.hours"), f64::from(care), "care");
        let prof_v = val(&out.solution, "dept.profit");
        close(prof_v, f64::from(profit), "profit");
        let r = R::from_lexicographic_outcome(&lex_p, &out, None, Vec::new()).expect("receipt");
        assert_eq!(r.stages.len(), 2);
        assert_eq!(r.receipt_sha256.len(), 64);
        assert_eq!(r.solver_version, SOLVER_VERSION);
    });
}
fn economics(cs: [Option<f64>; 4], sf: Option<(T, f64)>) -> Result<(f64, Option<f64>), u8> {
    let chk = |(tier, val)| match tier {
        Ch | Sf => (val > 0.0 && val < 1.0).then_some(val).ok_or(4),
        Ln | Sm | Ot => Err(3),
    };
    let floor = sf.map(chk).transpose()?;
    let (has_b, has_i) = (cs[0].or(cs[1]).is_some(), cs[2].or(cs[3]).is_some());
    let (pair, below) = match (has_b, has_i) {
        (true, true) => return Err(2),
        (true, false) => ((cs[0], cs[1]), true),
        (false, true) => ((cs[2], cs[3]), false),
        (false, false) => return floor.map(|v| (v, None)).ok_or(0),
    };
    let (Some(lhs), Some(rhs)) = pair else {
        return Err(2);
    };
    if lhs <= 0.0 || rhs <= 0.0 {
        return Err(1);
    }
    let ratio = 1.0 / (1.0 + rhs / lhs);
    let wins = floor.filter(|&val| if below { val < ratio } else { val > ratio });
    Ok(wins.map_or((ratio, None), |val| (val, Some(ratio))))
}
#[test]
fn asymmetric_economics_derives_thresholds_overrides_and_refuses_defaults() {
    crate::hegel(256, |tc| {
        let pick = |hi: i32| usize::try_from(int(&tc, 0, hi)).expect("pick");
        let mag = |tc: &TestCase| f64::from(int(tc, 1, 999)) * 10_f64.powi(int(tc, -5, 305));
        let cost = || [None, Some(0.0), Some(mag(&tc)), Some(mag(&tc))][pick(3)];
        let costs = [cost(), cost(), cost(), cost()];
        let safety = (pick(1) == 1).then(|| (TIERS[pick(4)], f64::from(int(&tc, 0, 100)) / 100.0));
        let id = ["", " ", "risk"][pick(2)];
        let binary_costs = BC {
            false_positive_cost: costs[0],
            false_negative_cost: costs[1],
        };
        let inventory_costs = IC {
            underage_cost: costs[2],
            overage_cost: costs[3],
        };
        let mk_sf = |(tier, enforced_value)| Sfo {
            tier,
            enforced_value,
            rationale: "r".into(),
        };
        let input = DEI {
            decision_id: id.into(),
            binary_costs,
            inventory_costs,
            safety_floor: safety.map(mk_sf),
        };
        let expected = [economics(costs, safety), Err(5)][usize::from(id.trim().is_empty())];
        let to_ov = |pol: P| match &pol.kind {
            EK::LexicographicSafetyFloor {
                overrides_expected_cost_value: v,
                ..
            } => (pol.effective_value(), *v),
            EK::BayesOptimalThreshold { .. } | EK::NewsvendorQuantile { .. } => {
                (pol.effective_value(), None)
            }
        };
        let to_err = |err: ER| match err {
            ER::UndeclaredAsymmetricRisk { .. } => 0,
            ER::InvalidCost { .. } => 1,
            ER::AmbiguousCostModel { .. } => 2,
            ER::InvalidSafetyFloorTier { .. } => 3,
            ER::InvalidSafetyFloorValue { .. } => 4,
            ER::EmptyIdentifier(_) => 5,
        };
        let found = P::derive(&input).map(to_ov).map_err(to_err);
        let (Ok(got), Ok(want)) = (found, expected) else {
            return assert_eq!(found.err(), expected.err());
        };
        if !safety.is_some_and(|sf| (sf.1 - want.1.unwrap_or(want.0)).abs() < 1e-9) {
            close(got.0, want.0, "value");
            assert_eq!(got.1.is_some(), want.1.is_some());
            close(got.1.unwrap_or(0.0), want.1.unwrap_or(0.0), "override");
        }
    });
}
#[test]
fn fail_closed_statuses_and_deterministic_receipt_commitments() {
    let cfg = SolverConfig::default();
    let var_x = |top: f64| vec![V::continuous("x", 0.0, top)];
    crate::hegel(32, |tc| {
        let (upper, lo, hi) = (int(&tc, 1, 30), int(&tc, 0, 30), int(&tc, 0, 30));
        let win = vec![
            C::ge("lo", [("x", 1.0)], f64::from(lo)),
            C::le("hi", [("x", 1.0)], f64::from(hi)),
        ];
        let win_lp = lp(var_x(f64::from(upper)), win, O::minimize([("x", 1.0)]));
        let out = np::solve_lp(&win_lp, &cfg).expect("lp");
        let feas = lo <= hi.min(upper);
        assert_eq!(out.status, [S::Infeasible, S::Optimal][usize::from(feas)]);
        let (gx, wx) = (
            val(&out.solution, "x"),
            [-1.0, f64::from(lo)][usize::from(feas)],
        );
        close(gx, wx, "lo");
        let bnd = tc.draw(gs::booleans());
        let top = [f64::INFINITY, f64::from(upper)][usize::from(bnd)];
        let free = lp(var_x(top), Vec::new(), O::maximize([("x", 1.0)]));
        let st_f = np::solve_lp(&free, &cfg).expect("free").status;
        assert_eq!(st_f, [S::Unbounded, S::Optimal][usize::from(bnd)]);
        let pairs = int(&tc, 0, 5);
        let cap = f64::from(pairs.saturating_mul(2).saturating_add(1));
        let ints = vec![V::integer("x", 0.0, 3.0), V::integer("y", 0.0, 3.0)];
        let cons = vec![C::le("c", [("x", 2.0), ("y", 2.0)], cap)];
        let prob: MilpProblem = lp(ints, cons, O::maximize([("x", 3.0), ("y", 2.0)])).into();
        let mixed = vec![V::integer("x", 0.0, 10.0), V::continuous("y", 0.0, 3.0)];
        let limit = C::le("limit", [("x", 1.0), ("y", 1.0)], f64::from(pairs) + 3.5);
        let branch = lp(mixed, vec![limit], O::maximize([("x", 1.0), ("y", 2.0)])).into();
        let exh = np::solve_milp(&branch, &cfg_with(|c| c.max_bnb_nodes = 1)).expect("budget");
        assert!(exh.status == S::WorkBudgetExhausted && exh.solution.is_empty());
        let c0 = vec![C::le("c", [("x", 1.0)], 5.0)];
        let lp0 = lp(var_x(10.0), c0, O::maximize([("x", 1.0)]));
        let it0 = np::solve_lp(&lp0, &cfg_with(|c| c.max_simplex_iterations = 0)).expect("it");
        assert_eq!(it0.status, S::WorkBudgetExhausted);
        let o1 = np::solve_milp(&prob, &cfg).expect("o1");
        let o2 = np::solve_milp(&prob, &cfg).expect("o2");
        let (xs, ys) = (pairs.min(3), pairs.saturating_sub(pairs.min(3)).min(3));
        let best = f64::from(xs.saturating_mul(3).saturating_add(ys.saturating_mul(2)));
        close(o1.objective_value.unwrap_or(-1.0), best, "milp");
        let rec = |o: &_| R::from_milp_outcome(&prob, o, None, Vec::new()).expect("r");
        let (r1, r2) = (rec(&o1), rec(&o2));
        assert_eq!(r1.to_canonical_json_bytes(), r2.to_canonical_json_bytes());
        let gap_ok = r1.optimality_gap.is_some_and(|gap| gap.abs() <= 1e-12);
        assert!(gap_ok && r1.max_constraint_violation <= 1e-8);
        let tol = f64::from(int(&tc, 1, 50)) / 1000.0;
        let loose = np::solve_milp(&prob, &cfg_with(|c| c.integrality_tolerance = tol));
        assert_eq!(
            matches!(loose, Err(SolveError::InvalidNumber(_))),
            tol > 0.01
        );
        let tier = TIERS[usize::try_from(int(&tc, 0, 4)).expect("tier")];
        let slack = tc.draw(gs::booleans());
        let lex = |stages| LexicographicProblem {
            variables: var_x(1.0),
            constraints: Vec::new(),
            stages,
        };
        assert_eq!(
            np::solve_lexicographic(&lex(Vec::new()), &cfg),
            Err(SolveError::EmptyStages)
        );
        let st = LexicographicStage {
            tier,
            label: "stage".into(),
            objective: O::maximize([("x", 1.0)]),
            epsilon_tolerance: [0.0, 0.1][usize::from(slack)],
        };
        let staged = np::solve_lexicographic(&lex(vec![st]), &cfg);
        let refd = matches!(staged, Err(SolveError::InvalidNumber(_)));
        assert_eq!(refd, slack && tier.is_hard_non_compensatory());
    });
}
