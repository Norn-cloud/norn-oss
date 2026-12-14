#![allow(clippy::arithmetic_side_effects, reason = "fixtures")]
#![allow(clippy::as_conversions, clippy::expect_used, reason = "fixtures")]
#![allow(clippy::pedantic, reason = "fixtures")]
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

#[rustfmt::skip]
const INT: CoreType = CoreType::Int(IntRange { lo: i64::MIN, hi: i64::MAX });
#[rustfmt::skip]
fn v(id: u32) -> ValueId { ValueId::from_raw(id) }
#[rustfmt::skip]
fn b(id: u32, ty: CoreType, op: Op) -> Let { Let { id: v(id), ty, op } }
#[rustfmt::skip]
fn ci(id: u32, n: i64) -> Let { b(id, INT, Op::Const { value: Literal::Int(n) }) }
#[rustfmt::skip]
fn dec2() -> CoreType { CoreType::Decimal(Box::new(DecimalTy { scale: 2, lo: DecimalLiteral("-999999.99".into()), hi: DecimalLiteral("999999.99".into()), rounding: None })) }
#[rustfmt::skip]
fn eval(lets: Vec<Let>, result: u32, params: Vec<(Param, CoreValue)>) -> Result<Value, ExprError> {
    let fail = |e: String| ExprError::Evaluation { message: e };
    let (mut pdefs, mut pvals) = (IdxVec::new(), Vec::with_capacity(params.len()));
    for (p, val) in params { pdefs.push(p).map_err(|e| fail(e.to_string()))?; pvals.push(val); }
    let core = admit_core(CoreProgram { params: pdefs, tables: IdxVec::new(), body: Block { lets, result: v(result) } }, &CoreEnv { aliases: BTreeMap::new(), budget: 10_000 }).map_err(|e| fail(e.to_string()))?;
    let inputs = ValidatedInputs::new(&core, pvals, BTreeMap::new()).map_err(|e| fail(e.to_string()))?;
    evaluate_core_metered(&core, &inputs, EvaluationBudget::new(10_000)).result.map(norn_expr::Evaluation::into_value)
}

#[test]
#[rustfmt::skip]
fn typed_core_arithmetic_div_date_text_and_option_corpus() {
    crate::check_property([(BinOp::Add, 7_i64, 5_i64, 12_i64), (BinOp::Sub, 7, 5, 2), (BinOp::Mul, -3, 4, -12), (BinOp::Min, 7, 5, 5), (BinOp::Max, 7, 5, 7)], |(fun, x, y, want)| {
        assert_eq!(eval(vec![ci(0, x), ci(1, y), b(2, INT, Op::Bin { fun, lhs: v(0), rhs: v(1) })], 2, Vec::new()).expect("arith"), Value::from(want));
    });
    crate::check_property([(Rounding::TowardZero, Some("0.33")), (Rounding::Floor, Some("0.33")), (Rounding::HalfEven, Some("0.33")), (Rounding::HalfAwayFromZero, Some("0.33")), (Rounding::Refuse, None)], |(rounding, want)| {
        let res = eval(vec![ci(0, 1), ci(1, 3), b(2, dec2(), Op::Div { num: v(0), den: v(1), rounding, scale: 2 })], 2, Vec::new());
        assert_eq!(res.ok(), want.map(|s| Value::Number(s.parse().expect("n"))));
    });
    crate::check_property([(DateOverflowMode::Clamp, true), (DateOverflowMode::Reject, false)], |(mode, ok)| {
        let d = b(0, CoreType::Date, Op::Const { value: Literal::Date("2024-01-31".into()) });
        let res = eval(vec![d, ci(1, 1), b(2, CoreType::Date, Op::DateAddMonths { date: v(0), months: v(1), mode })], 2, Vec::new());
        assert_eq!(res.ok(), ok.then(|| Value::from("2024-02-29")));
    });
    let tty = CoreType::Text { max_bytes: 32 };
    let ll = vec![b(0, tty.clone(), Op::Param { param: ParamId::from_raw(0) }), b(1, INT, Op::Un { fun: UnOp::Len, arg: v(0) })];
    assert_eq!(eval(ll, 1, vec![(Param { name: "s".into(), ty: tty }, CoreValue::Text("hello".into()))]).expect("len"), Value::from(5_i64));
    let ul = vec![b(0, CoreType::Option { inner: Box::new(INT) }, Op::Const { value: Literal::None }), b(1, INT, Op::Unwrap { value: v(0) })];
    assert!(eval(ul, 1, Vec::new()).is_err());
}
