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

//! Structural and static cost bounds of `norn-expr/4` and the metered evaluation budget.
use super::support::env_for;
use norn_expr::check::codes;
use norn_expr::{
    EnvOptions, EvaluationBudget, ExprError, Expression, Number, Type, Value, ZenTypeEnv,
    check_expression_with,
};
use norn_ir::ResourceLimitProfile;
use std::collections::BTreeMap;

const SKU: &str = "retail.Sku";
fn limits() -> ResourceLimitProfile {
    ResourceLimitProfile::norn_limits_v1()
}
fn metered_at_bound(expression: &Expression, context: &Value, bound: u64) -> norn_expr::Evaluation {
    let source = expression.source();
    let ev = expression
        .evaluate(context, EvaluationBudget::new(bound))
        .unwrap_or_else(|e| panic!("`{source}` (estimate {bound}): {e}"));
    assert!(
        ev.units_used() <= bound,
        "`{source}`: metered {}, estimated {bound}",
        ev.units_used()
    );
    ev
}

fn compile_rejects(source: &str, code: &str) {
    match Expression::compile(source) {
        Err(ExprError::Compile { message }) => assert!(message.contains(code), "{message}"),
        other => panic!("expected a compile error with {code}, got {other:?}"),
    }
}

#[test]
fn temporal_timestamp_copy_estimate_bounds_canonical_widths() {
    let ctx = Value::object::<String>([]);
    crate::check_property(0..=999_u32, |ms| {
        let frac = format!(".{ms:03}000000");
        let want = if ms == 0 {
            String::new()
        } else {
            format!(".{ms:03}")
        };
        let src = format!("timestamp('2026-01-01T00:00:00{frac}Z')");
        assert_eq!(
            evaluate_at_estimate(&src, &ctx).0.value(),
            &Value::from(format!("2026-01-01T00:00:00{want}Z")),
            "{src}"
        );
    });
    for (frac, secs) in [(".125", 2), (".999", 1)] {
        let src = format!("add_seconds(timestamp('2026-01-01T00:00:00{frac}Z'), {secs})");
        assert_eq!(
            evaluate_at_estimate(&src, &ctx).0.value(),
            &Value::from(format!("2026-01-01T00:00:0{secs}{frac}Z")),
            "{src}"
        );
    }
}

fn canonical_bytes(value: &Value) -> usize {
    use norn_ir::canonical::{JsonValue, serialize};
    fn json(value: &Value) -> JsonValue {
        match value {
            Value::Null => JsonValue::Null,
            Value::Bool(b) => JsonValue::Bool(*b),
            Value::Number(n) => JsonValue::Number(n.as_str().to_owned()),
            Value::String(s) => JsonValue::String(s.clone()),
            Value::Array(items) => JsonValue::Array(items.iter().map(json).collect()),
            Value::Object(entries) => {
                JsonValue::Object(entries.iter().map(|(k, v)| (k.clone(), json(v))).collect())
            }
        }
    }
    serialize(&json(value)).expect("canonical").len()
}
fn actor_with(auth_method: &str, roles: Vec<Value>) -> Value {
    let scope = Value::object([("orgId", Value::from("o")), ("tenantId", Value::Null)]);
    Value::object([(
        "actor",
        Value::object([
            ("actorKind", Value::from("user")),
            ("subjectId", Value::from("u")),
            ("agentSessionId", Value::Null),
            ("capability", Value::from("c")),
            ("roles", Value::Array(roles)),
            ("authMethod", Value::from(auth_method)),
            ("scope", scope),
        ]),
    )])
}
fn evaluate_at_estimate(source: &str, context: &Value) -> (norn_expr::Evaluation, u64) {
    let expr = Expression::compile(source).expect("compile");
    let bound = check_expression_with(&expr, &env_for(SKU), &Type::Json, &limits())
        .unwrap_or_else(|d| panic!("`{source}`: {d:?}"))
        .cost()
        .units();
    (metered_at_bound(&expr, context, bound), bound)
}
fn bound_and_use(source: &str, context: &Value) -> (u64, u64) {
    let (ev, b) = evaluate_at_estimate(source, context);
    (ev.units_used(), b)
}

#[test]
fn evaluator_inputs_are_nfc_normalized_so_canonical_bytes_bound_them() {
    crate::check_property(100_000..=100_002, |count| {
        let decomposed = "e\u{301}".repeat(count);
        let ctx = actor_with(&decomposed, Vec::new());
        let canonical = canonical_bytes(&ctx);
        assert!(
            canonical as u64 <= limits().slice.max_canonical_bytes && decomposed.len() > canonical
        );
        let (used, bound) = bound_and_use("actor.authMethod == actor.authMethod", &ctx);
        assert!(
            used <= bound && used > 400_000,
            "metered {used}, bound {bound}"
        );
        assert_eq!(
            Expression::compile("actor.authMethod")
                .expect("c")
                .evaluate(&ctx, EvaluationBudget::default())
                .expect("e")
                .into_value(),
            Value::from("\u{e9}".repeat(count))
        );
    });
}

#[test]
fn result_copies_charge_every_value() {
    crate::check_property(1000..=1002, |count| {
        let expr = Expression::compile("map(xs, xs)").expect("compile");
        let ctx = Value::object([("xs", Value::Array(vec![Value::from(""); count]))]);
        assert!(matches!(
            expr.evaluate(&ctx, EvaluationBudget::default()),
            Err(ExprError::BudgetExhausted { .. })
        ));
        let ctx = actor_with("token", vec![Value::from(""); 60_000]);
        assert!(canonical_bytes(&ctx) as u64 <= limits().slice.max_canonical_bytes);
        let (used, bound) = bound_and_use("actor.roles", &ctx);
        assert!(
            used > 60_000 && used <= bound,
            "metered {used}, estimated {bound}"
        );
    });
}

#[test]
fn wide_shallow_multi_bracket_expression_admits_while_deep_nesting_fails() {
    let env = ZenTypeEnv::input_only(
        BTreeMap::from([
            ("taxable".into(), Type::Number),
            ("expected".into(), Type::Number),
        ]),
        EnvOptions::default(),
    )
    .expect("env");
    let brackets: Vec<String> = (0_u32..40).map(|i| { let (lo, hi) = (i * 1000, (i + 1) * 1000); format!("((input.taxable > {lo}) ? (((input.taxable < {hi}) ? input.taxable : {hi}) - {lo}) : 0)") }).collect();
    let source = format!("({}) == input.expected", brackets.join(" + "));
    assert!(source.bytes().filter(|b| b"().+-?:<>=".contains(b)).count() > 512);
    let expr = Expression::compile(&source).expect("c");
    let units = check_expression_with(&expr, &env, &Type::Bool, &limits())
        .expect("ok")
        .cost()
        .units();
    crate::check_property((-500..=50_000_i64).step_by(500), |taxable| {
        for expected in [taxable, taxable.clamp(0, 40_000), taxable + 1] {
            let holds = expected == taxable.clamp(0, 40_000);
            let ctx = Value::object([(
                "input",
                Value::object([
                    ("taxable", Value::Number(Number::from(taxable))),
                    ("expected", Value::Number(Number::from(expected))),
                ]),
            )]);
            assert_eq!(
                metered_at_bound(&expr, &ctx, units).value(),
                &Value::Bool(holds)
            );
        }
    });
    for bad in [
        format!("{}1{}", "(".repeat(130), ")".repeat(130)),
        format!("{}1", "-".repeat(130)),
        format!("input{}", ".taxable".repeat(130)),
    ] {
        compile_rejects(&bad, codes::BOUND_DEPTH);
    }
}
