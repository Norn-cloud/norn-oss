//! Declaration lowering correspondence, not solver evidence.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "bounded test fixtures"
)]
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn exact_decimal_lowering_agrees_with_native_arithmetic(a in 0..100_i64, b in 0..100_i64) {
        let fields = BTreeMap::from([("amount".into(), "a".into()), ("remaining".into(), "b".into())]);
        let expr = "input.amount - input.remaining + 0.250";
        let lowered = super::finite::expression(expr, &fields, 2).expect("lower");
        let native = norn_expr::Expression::compile(expr).expect("native").evaluate(&norn_expr::Value::object([("input", norn_expr::Value::object([("amount", norn_expr::Value::Number(format!("0.{a:02}").parse().expect("decimal"))), ("remaining", norn_expr::Value::Number(format!("0.{b:02}").parse().expect("decimal")))]))]), norn_expr::EvaluationBudget::new(100)).expect("native eval");
        let translated = norn_expr::Expression::compile(&lowered).expect("common grammar").evaluate(&norn_expr::Value::object([("a", a.into()), ("b", b.into())]), norn_expr::EvaluationBudget::new(100)).expect("lowered eval");
        let scaled_native = norn_expr::Expression::compile("value * 100").expect("scale oracle").evaluate(&norn_expr::Value::object([("value", native.value().clone())]), norn_expr::EvaluationBudget::new(100)).expect("oracle");
        prop_assert_eq!(scaled_native.value(), translated.value());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn affine_projection_agrees_with_native_expression(x in -1000..1000_i64, y in -1000..1000_i64, c in 0..1000_i64) {
        let source = format!("-(x - y) + x - (y + {c}) + x");
        let affine = super::transition::affine(&source, &BTreeSet::from(["x".into(), "y".into()])).expect("affine");
        let result = [("x", x), ("y", y)].into_iter().try_fold(affine.constant, |sum, (symbol, value)| {
            sum.checked_add(affine.coefficients.get(symbol).copied().unwrap_or(0).checked_mul(i128::from(value))?)
        }).expect("bounded evaluation");
        let native = norn_expr::Expression::compile(&source).expect("native").evaluate(
            &norn_expr::Value::object([("x", x.into()), ("y", y.into())]),
            norn_expr::EvaluationBudget::new(100)).expect("native evaluation");
        prop_assert_eq!(native.value(), &norn_expr::Value::Number(result.to_string().parse().expect("exact")));
    }
}
