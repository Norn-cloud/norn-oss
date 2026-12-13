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
use super::support;
use norn_expr::{
    EvaluationBudget, Expression, Number, Type, UnaryTest, Value, check_expression_with,
    check_unary_with,
};
use norn_ir::ResourceLimitProfile;
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::Value as Json;
fn to_value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => Value::Number(
            n.to_string()
                .parse::<Number>()
                .unwrap_or_else(|err| panic!("corpus number {n}: {err}")),
        ),
        Json::String(s) => Value::String(s.clone()),
        Json::Array(items) => Value::Array(items.iter().map(to_value).collect()),
        Json::Object(entries) => {
            Value::object(entries.iter().map(|(k, v)| (k.clone(), to_value(v))))
        }
    }
}
fn subject_type(value: &Json) -> Type {
    match value {
        Json::Null | Json::Object(_) => Type::Json,
        Json::Bool(_) => Type::Bool,
        Json::Number(_) => Type::Number,
        Json::String(_) => Type::text(),
        Json::Array(items) => items.first().map_or(Type::Json, subject_type).list(),
    }
}
#[test]
fn zen_corpus_admitted_cases_match_oracle_within_cost_budget() {
    let corpus: Json =
        serde_json::from_str(include_str!("fixtures/zen_corpus.json")).expect("corpus decodes");
    let cases = corpus["cases"].as_array().expect("cases");
    let env = support::Model::retail().env();
    let limits = ResourceLimitProfile::norn_limits_v1();
    Hegel::new(|tc| {
        let idx = tc.draw(gs::integers::<usize>().max_value(cases.len().saturating_sub(1)));
        let case = cases.get(idx).expect("case");
        let source = case["expression"].as_str().expect("expression");
        let input = &case["input"];
        let output = to_value(&case["output"]);
        match case["mode"].as_str().expect("mode") {
            "standard" => {
                if let Ok(expr) = Expression::compile(source) {
                    match check_expression_with(&expr, &env, &Type::Json, &limits) {
                        Ok(checked) => {
                            let context = if input.is_null() {
                                Value::object::<String>([])
                            } else {
                                to_value(input)
                            };
                            let value = expr
                                .evaluate(&context, EvaluationBudget::new(checked.cost().units()))
                                .unwrap_or_else(|err| panic!("admitted `{source}` failed: {err}"))
                                .into_value();
                            assert_eq!(value, output, "admitted `{source}`");
                        }
                        Err(diagnostics) => assert!(!diagnostics.is_empty(), "`{source}`"),
                    }
                }
            }
            "unary" => {
                if let Ok(test) = UnaryTest::compile(source) {
                    let subject = &input["$"];
                    match check_unary_with(&test, &env, &subject_type(subject), &limits) {
                        Ok(bound) => {
                            let result = test
                                .evaluate(
                                    &to_value(input),
                                    &to_value(subject),
                                    EvaluationBudget::new(bound.units()),
                                )
                                .unwrap_or_else(|err| panic!("admitted `{source}` failed: {err}"));
                            assert_eq!(Value::Bool(result), output, "admitted `{source}`");
                        }
                        Err(diagnostics) => assert!(!diagnostics.is_empty(), "`{source}`"),
                    }
                }
            }
            other => panic!("unknown mode {other}"),
        }
    })
    .settings(
        Settings::new()
            .test_cases(512)
            .derandomize(true)
            .database(None),
    )
    .run();
}
