#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! Static worst-case fuel bounds, replayable Core fuel certificates, and
//! sticky metered evaluation budgets under `norn-core/1`.

use std::collections::BTreeMap;

use norn_core::{CoreEnv, ValidatedInputs, admit_core};
use norn_expr::{
    EvaluationBudget, ExprError, TurnFuel, certify_program, evaluate_core_metered, fuel_semantics,
    sort_cost,
};
use norn_ir::ResourceLimitProfile;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};

const INT: CoreType = CoreType::Int(IntRange {
    lo: i64::MIN,
    hi: i64::MAX,
});

fn chain(steps: u32) -> CoreProgram {
    let mut lets = vec![Let {
        id: ValueId::from_raw(0),
        ty: INT,
        op: Op::Const {
            value: Literal::Int(1),
        },
    }];
    for idx in 1..=steps {
        lets.push(Let {
            id: ValueId::from_raw(idx),
            ty: INT,
            op: Op::Bin {
                fun: BinOp::Add,
                lhs: ValueId::from_raw(idx - 1),
                rhs: ValueId::from_raw(0),
            },
        });
    }
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets,
            result: ValueId::from_raw(steps),
        },
    }
}

#[test]
fn core_fuel_certificates_bounds_and_sticky_turn_fuel() {
    let limits = ResourceLimitProfile::norn_limits_v1();
    let env = CoreEnv {
        aliases: BTreeMap::new(),
        budget: limits.decide.fuel_units,
    };
    let prog = chain(8);
    let (admitted, cert) = certify_program(&prog, &env, &limits).expect("certifies");
    assert!(cert.units > 0 && cert.statement.len() == 64 && cert.semantics.len() == 64);
    assert_eq!(cert.semantics, fuel_semantics().expect("semantics"));
    assert_eq!(cert.units, admitted.report().cost_bound);
    assert!(cert.verify(&prog, &env, &limits).is_ok());

    let mut bad = cert.clone();
    bad.units += 1;
    assert!(bad.verify(&prog, &env, &limits).is_err());
    bad = cert;
    bad.semantics = "0".repeat(64);
    assert!(bad.verify(&prog, &env, &limits).is_err());
    assert!(
        certify_program(
            &prog,
            &CoreEnv {
                aliases: BTreeMap::new(),
                budget: 2
            },
            &limits
        )
        .is_err()
    );

    let inputs = ValidatedInputs::new(&admitted, Vec::new(), BTreeMap::new()).expect("inputs");
    let eval = evaluate_core_metered(&admitted, &inputs, EvaluationBudget::new(10_000))
        .result
        .expect("ok");
    assert!(eval.units_used() > 0 && eval.units_used() <= admitted.report().cost_bound);

    let mut tank = TurnFuel::new(eval.units_used() - 1);
    let hit = tank.spend(|b| evaluate_core_metered(&admitted, &inputs, b));
    assert!(matches!(hit.result, Err(ExprError::BudgetExhausted { .. })) && tank.remaining() == 0);
    let tiny = admit_core(chain(1), &env).expect("tiny");
    let tiny_in = ValidatedInputs::new(&tiny, Vec::new(), BTreeMap::new()).expect("in");
    let next = tank.spend(|b| evaluate_core_metered(&tiny, &tiny_in, b));
    assert!(matches!(
        next.result,
        Err(ExprError::BudgetExhausted { limit: 0, used: 1 })
    ));
    assert!(sort_cost(1) <= sort_cost(16) && sort_cost(16) < sort_cost(256));
}
