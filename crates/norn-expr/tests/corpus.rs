#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
    clippy::panic,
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

//! Typed Core evaluation corpus (`norn-core/1`). `tests/fixtures/zen_corpus.json`
//! stays untouched pending integration migration of agreement tests.

use std::collections::BTreeMap;

use norn_core::{CoreEnv, ValidatedInputs, Value as CoreValue, admit_core};
use norn_expr::{EvaluationBudget, ExprError, Value, evaluate_core_metered};
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, DateOverflowMode, Let, Literal, Op, Param, UnOp,
};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{DecimalLiteral, Rounding};

const INT: CoreType = CoreType::Int(IntRange {
    lo: i64::MIN,
    hi: i64::MAX,
});
fn vid(raw: u32) -> ValueId {
    ValueId::from_raw(raw)
}
fn binding(id: u32, ty: CoreType, op: Op) -> Let {
    Let {
        id: vid(id),
        ty,
        op,
    }
}
fn dec2() -> CoreType {
    CoreType::Decimal(Box::new(DecimalTy {
        scale: 2,
        lo: DecimalLiteral("-999999.99".into()),
        hi: DecimalLiteral("999999.99".into()),
        rounding: None,
    }))
}
fn eval(lets: Vec<Let>, result: u32, params: Vec<(Param, CoreValue)>) -> Result<Value, ExprError> {
    let mut pdefs = IdxVec::new();
    let mut pvals = Vec::with_capacity(params.len());
    for (p, v) in params {
        pdefs.push(p).expect("param");
        pvals.push(v);
    }
    let prog = CoreProgram {
        params: pdefs,
        tables: IdxVec::new(),
        body: Block {
            lets,
            result: vid(result),
        },
    };
    let env = CoreEnv {
        aliases: BTreeMap::new(),
        budget: 10_000,
    };
    let core = admit_core(prog, &env).expect("admit");
    let inputs = ValidatedInputs::new(&core, pvals, BTreeMap::new()).expect("inputs");
    evaluate_core_metered(&core, &inputs, EvaluationBudget::new(10_000))
        .result
        .map(norn_expr::Evaluation::into_value)
}

#[test]
fn typed_core_arithmetic_div_date_text_and_option_corpus() {
    for (op, a, b, want) in [
        (BinOp::Add, 7_i64, 5_i64, 12_i64),
        (BinOp::Sub, 7, 5, 2),
        (BinOp::Mul, -3, 4, -12),
        (BinOp::Min, 7, 5, 5),
        (BinOp::Max, 7, 5, 7),
    ] {
        let lets = vec![
            binding(
                0,
                INT,
                Op::Const {
                    value: Literal::Int(a),
                },
            ),
            binding(
                1,
                INT,
                Op::Const {
                    value: Literal::Int(b),
                },
            ),
            binding(
                2,
                INT,
                Op::Bin {
                    fun: op,
                    lhs: vid(0),
                    rhs: vid(1),
                },
            ),
        ];
        assert_eq!(eval(lets, 2, Vec::new()).expect("arith"), Value::from(want));
    }
    for (mode, want) in [
        (Rounding::TowardZero, Some("0.33")),
        (Rounding::Floor, Some("0.33")),
        (Rounding::HalfEven, Some("0.33")),
        (Rounding::HalfAwayFromZero, Some("0.33")),
        (Rounding::Refuse, None),
    ] {
        let lets = vec![
            binding(
                0,
                INT,
                Op::Const {
                    value: Literal::Int(1),
                },
            ),
            binding(
                1,
                INT,
                Op::Const {
                    value: Literal::Int(3),
                },
            ),
            binding(
                2,
                dec2(),
                Op::Div {
                    num: vid(0),
                    den: vid(1),
                    rounding: mode,
                    scale: 2,
                },
            ),
        ];
        let res = eval(lets, 2, Vec::new());
        match want {
            Some(s) => assert_eq!(res.expect("div"), Value::Number(s.parse().expect("n"))),
            None => assert!(res.is_err()),
        }
    }
    for (mode, ok) in [
        (DateOverflowMode::Clamp, true),
        (DateOverflowMode::Reject, false),
    ] {
        let lets = vec![
            binding(
                0,
                CoreType::Date,
                Op::Const {
                    value: Literal::Date("2024-01-31".into()),
                },
            ),
            binding(
                1,
                INT,
                Op::Const {
                    value: Literal::Int(1),
                },
            ),
            binding(
                2,
                CoreType::Date,
                Op::DateAddMonths {
                    date: vid(0),
                    months: vid(1),
                    mode,
                },
            ),
        ];
        let res = eval(lets, 2, Vec::new());
        if ok {
            assert_eq!(res.expect("clamp"), Value::from("2024-02-29"));
        } else {
            assert!(res.is_err());
        }
    }
    let text_ty = CoreType::Text { max_bytes: 32 };
    let len_lets = vec![
        binding(
            0,
            text_ty.clone(),
            Op::Param {
                param: ParamId::from_raw(0),
            },
        ),
        binding(
            1,
            INT,
            Op::Un {
                fun: UnOp::Len,
                arg: vid(0),
            },
        ),
    ];
    assert_eq!(
        eval(
            len_lets,
            1,
            vec![(
                Param {
                    name: "s".into(),
                    ty: text_ty
                },
                CoreValue::Text("hello".into())
            )]
        )
        .expect("len"),
        Value::from(5_i64)
    );
    let unwrap_lets = vec![
        binding(
            0,
            CoreType::Option {
                inner: Box::new(INT),
            },
            Op::Const {
                value: Literal::None,
            },
        ),
        binding(1, INT, Op::Unwrap { value: vid(0) }),
    ];
    assert!(eval(unwrap_lets, 1, Vec::new()).is_err());
}
