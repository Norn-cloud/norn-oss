use std::collections::BTreeMap;

use norn_core::{AdmittedCore, EvalExit, Totality, TurnFuel, ValidatedInputs, Value, eval};
use norn_ir::v2::core::{BinOp, Literal};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::super::super::prove_core_program_metered;
use super::{CertBudget, CoreProofOutcome, GoalContext, Scope, TestResult, admit_prog, int_ty};

impl Scope<'_> {
    fn ge_const(&mut self, lhs: ValueId, bound: i64) -> TestResult<ValueId> {
        let rhs = self.lit(int_ty(bound, bound), Literal::Int(bound))?;
        self.cmp(BinOp::Ge, lhs, rhs)
    }
}

fn admit_total(
    build: impl FnOnce(&mut Scope<'_>) -> TestResult<ValueId>,
) -> TestResult<AdmittedCore> {
    let core = admit_prog(build)??;
    assert_eq!(core.totality(), Totality::Total);
    Ok(core)
}

const fn goal_context() -> GoalContext {
    GoalContext {
        definition_digest: [1_u8; 32],
        frame_assumptions_digest: [2_u8; 32],
        semantics_version: 1,
        arithmetic_scale: 0,
    }
}

fn meter_budget() -> CertBudget {
    CertBudget {
        cases: 256,
        steps: 16_384,
        ..CertBudget::default()
    }
}

fn assert_no_partial_credit(name: &str, core: &AdmittedCore) -> TestResult {
    let ctx = goal_context();
    let budget = meter_budget();
    let ample = budget.steps.saturating_mul(budget.cases);

    let mut fuel = TurnFuel::new(ample);
    let outcome = prove_core_program_metered(core, &ctx, &budget, &mut fuel);
    let CoreProofOutcome::Proved { certificates } = &outcome else {
        return Err(format!("expected Proved for {name}, got {outcome:?}").into());
    };
    let branch_count = u64::try_from(certificates.len())?;
    assert!(
        branch_count >= 2,
        "expected multiple branches for {name}, got {branch_count}"
    );
    let spent = fuel.spent();
    let legacy_charge = budget.steps.saturating_mul(branch_count);
    assert!(
        spent > 0 && spent < legacy_charge,
        "expected 0 < spent < {legacy_charge} for {name}, got {spent}"
    );

    let mut exact_fuel = TurnFuel::new(spent);
    let exact = prove_core_program_metered(core, &ctx, &budget, &mut exact_fuel);
    assert_eq!(exact, outcome, "{name}");
    assert_eq!(exact_fuel.spent(), spent, "{name}");
    assert_eq!(exact_fuel.remaining(), 0, "{name}");

    let after_spent = prove_core_program_metered(core, &ctx, &budget, &mut exact_fuel);
    assert!(
        matches!(after_spent, CoreProofOutcome::Unknown(_)),
        "expected Unknown after fuel depletion for {name}, got {after_spent:?}"
    );

    let quarter = spent.checked_div(4).ok_or("div")?;
    let half = spent.checked_div(2).ok_or("div")?;
    let three_quarters = spent.saturating_mul(3).checked_div(4).ok_or("div")?;
    let just_short = spent.saturating_sub(1);
    for cap in [0_u64, quarter, half, three_quarters, just_short] {
        let mut limited = TurnFuel::new(cap);
        let partial = prove_core_program_metered(core, &ctx, &budget, &mut limited);
        assert!(
            matches!(partial, CoreProofOutcome::Unknown(_)),
            "expected Unknown without partial credit at fuel {cap}/{spent} for {name}, got {partial:?}"
        );
        assert!(limited.spent() <= cap, "{name}");
    }
    Ok(())
}

#[test]
fn simple_affine_theorem_charges_actual_work_and_is_deterministic() -> TestResult {
    let core = admit_total(|sc| {
        let x = sc.param("x", int_ty(0, 100))?;
        sc.ge_const(x, 0)
    })?;
    let ctx = goal_context();
    let budget = meter_budget();
    let ample = budget.steps.saturating_mul(budget.cases);

    let mut fuel = TurnFuel::new(ample);
    let outcome = prove_core_program_metered(&core, &ctx, &budget, &mut fuel);
    let CoreProofOutcome::Proved { certificates } = &outcome else {
        return Err(format!("expected Proved, got {outcome:?}").into());
    };
    assert_ne!(certificates.as_slice(), []);

    let spent = fuel.spent();
    let steps = budget.steps;
    assert!(
        spent > 0 && spent < steps,
        "expected 0 < spent < {steps}, got {spent}"
    );
    assert_eq!(fuel.remaining(), ample.saturating_sub(spent));

    let mut repeat_fuel = TurnFuel::new(ample);
    let repeat = prove_core_program_metered(&core, &ctx, &budget, &mut repeat_fuel);
    assert_eq!(repeat, outcome);
    assert_eq!(repeat_fuel.spent(), spent);

    let mut exact_fuel = TurnFuel::new(spent);
    let exact = prove_core_program_metered(&core, &ctx, &budget, &mut exact_fuel);
    assert_eq!(exact, outcome);
    assert_eq!(exact_fuel.spent(), spent);
    assert_eq!(exact_fuel.remaining(), 0);

    for cap in [0_u64, spent.saturating_sub(1)] {
        let mut short_fuel = TurnFuel::new(cap);
        let short = prove_core_program_metered(&core, &ctx, &budget, &mut short_fuel);
        assert!(
            matches!(short, CoreProofOutcome::Unknown(_)),
            "expected Unknown at fuel {cap}, got {short:?}"
        );
        assert!(short_fuel.spent() <= cap);
    }
    Ok(())
}

#[test]
fn multi_branch_proof_grants_no_partial_credit_on_exhaustion() -> TestResult {
    let disjunctive = admit_total(|sc| {
        let x = sc.param("x", int_ty(0, 100))?;
        let y = sc.param("y", int_ty(0, 100))?;
        let gx = sc.ge_const(x, 0)?;
        let gy = sc.ge_const(y, 0)?;
        sc.cmp(BinOp::And, gx, gy)
    })?;
    let conditional = admit_total(|sc| {
        let flag = sc.param("flag", CoreType::Bool)?;
        let x = sc.param("x", int_ty(0, 100))?;
        let y = sc.param("y", int_ty(0, 100))?;
        let z = sc.param("z", int_ty(0, 100))?;
        sc.ite(
            CoreType::Bool,
            flag,
            |th| {
                let gx = th.ge_const(x, 0)?;
                let gz = th.ge_const(z, 0)?;
                th.cmp(BinOp::And, gx, gz)
            },
            |el| el.ge_const(y, 0),
        )
    })?;
    assert_no_partial_credit("disjunctive", &disjunctive)?;
    assert_no_partial_credit("conditional", &conditional)
}

#[test]
fn invalid_affine_formula_refutes_with_ample_fuel_and_unknown_when_short() -> TestResult {
    let core = admit_total(|sc| {
        let x = sc.param("x", int_ty(0, 100))?;
        sc.ge_const(x, 10)
    })?;
    let ctx = goal_context();
    let budget = meter_budget();
    let ample = budget.steps.saturating_mul(budget.cases);

    let mut fuel = TurnFuel::new(ample);
    let outcome = prove_core_program_metered(&core, &ctx, &budget, &mut fuel);
    let CoreProofOutcome::Refuted { model } = &outcome else {
        return Err(format!("expected Refuted, got {outcome:?}").into());
    };
    assert!(
        matches!(model.as_slice(), [Value::Int(v)] if (0..10).contains(v)),
        "unexpected counterexample: {model:?}"
    );
    let inputs = ValidatedInputs::new(&core, model.clone(), BTreeMap::new())?;
    assert_eq!(
        eval(&core, &inputs)?.exit,
        EvalExit::Value(Value::Bool(false))
    );

    let spent = fuel.spent();
    let steps = budget.steps;
    assert!(
        spent > 0 && spent < steps,
        "expected 0 < spent < {steps}, got {spent}"
    );

    let mut repeat_fuel = TurnFuel::new(ample);
    let repeat = prove_core_program_metered(&core, &ctx, &budget, &mut repeat_fuel);
    assert_eq!(repeat, outcome);
    assert_eq!(repeat_fuel.spent(), spent);
    let mut exact_fuel = TurnFuel::new(spent);
    assert_eq!(
        prove_core_program_metered(&core, &ctx, &budget, &mut exact_fuel),
        outcome
    );
    assert_eq!(exact_fuel.spent(), spent);
    assert!(exact_fuel.charge(0).is_ok());

    for cap in [0_u64, spent.saturating_sub(1)] {
        let mut short_fuel = TurnFuel::new(cap);
        let short = prove_core_program_metered(&core, &ctx, &budget, &mut short_fuel);
        assert!(
            matches!(short, CoreProofOutcome::Unknown(_)),
            "expected Unknown at fuel {cap}, got {short:?}"
        );
        assert_eq!(short_fuel.spent(), cap);
        assert!(short_fuel.charge(0).is_err());
    }
    Ok(())
}
