#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
    clippy::unwrap_used,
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

//! Conformance with the published profile `norn-zen/7` (`PROFILE.md`,
//! ): positive and negative fixtures per rule section, the
//! zen adoption review's mandatory counterexamples, and the pin that ties
//! `PROFILE.md`'s content to the profile id.

use super::support::{Model, fields, roomy_limits};
use norn_expr::check::{CHECKER_PROFILE, codes};
use norn_expr::{
    EnvOptions, EvaluationBudget, ExprError, Expression, Type, UnaryTest, Value, ZenTypeEnv,
    check_expression_with, check_unary_with, validate_evaluation_source,
    validate_unary_evaluation_source,
};
use norn_ir::{ObjectTypeDef, ResourceLimitProfile, TimezonePolicy};

fn probe_env() -> ZenTypeEnv {
    let model = Model::retail();
    let mut object_types: Vec<ObjectTypeDef> = model.object_types.clone();
    let mut properties: Vec<serde_json::Value> = (0..40)
        .map(
            |index| serde_json::json!({ "id": format!("p{index:02}"), "type": { "kind": "text" } }),
        )
        .collect();
    properties.push(serde_json::json!({ "id": "x", "type": { "kind": "text" } }));
    object_types.push(
        serde_json::from_value(serde_json::json!({ "name": "probe.O", "properties": properties }))
            .expect("probe type"),
    );
    let defs = norn_expr::EntityDefinitions {
        property_types: &model.property_types,
        interfaces: &model.interfaces,
        object_types: &object_types,
        extensions: &model.extensions,
    };
    ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default())
        .expect("env")
        .bind_input(fields([
            ("a", Type::Number),
            ("b", Type::Number),
            ("amount", Type::Number),
            ("s", Type::text()),
            ("flag", Type::Bool),
            ("date_a", Type::Date),
            ("date_b", Type::Date),
            (
                "timestamp_utc",
                Type::Timestamp {
                    timezone: TimezonePolicy::Utc,
                },
            ),
            (
                "timestamp_offset",
                Type::Timestamp {
                    timezone: TimezonePolicy::Offset,
                },
            ),
            ("o", Type::Record("probe.O".into())),
            ("maybe", Type::Record("probe.O".into()).optional()),
            ("xs", Type::Number.list()),
        ]))
        .expect("input")
}

/// The checker's verdict: `Ok` or the rejection codes (a source the engine
/// cannot even compile is rejected as `expr.syntax.invalid`).
fn verdict(source: &str, expected: &Type) -> Result<(), Vec<&'static str>> {
    let expr = match Expression::compile(source) {
        Ok(expr) => expr,
        Err(_) => return Err(vec![codes::SYNTAX]),
    };
    check_expression_with(&expr, &probe_env(), expected, &roomy_limits())
        .map(|_| ())
        .map_err(|diagnostics| diagnostics.iter().map(|d| d.code).collect())
}

#[track_caller]
fn admitted(source: &str, expected: &Type) {
    if let Err(codes) = verdict(source, expected) {
        panic!("`{source}` is in {CHECKER_PROFILE} but was rejected: {codes:?}");
    }
}

#[track_caller]
fn refused(source: &str, expected: &Type, allowed: &[&str]) {
    match verdict(source, expected) {
        Ok(()) => panic!("`{source}` is outside {CHECKER_PROFILE} but was admitted"),
        Err(found) => assert!(
            found.iter().any(|code| allowed.contains(code)),
            "`{source}`: expected one of {allowed:?}, got {found:?}"
        ),
    }
}

fn eval(source: &str, input: Value) -> Result<Value, ExprError> {
    Expression::compile(source)?
        .evaluate(
            &Value::object([("input", input)]),
            EvaluationBudget::default(),
        )
        .map(|evaluation| evaluation.value().clone())
}

const OUTSIDE: &[&str] = &[codes::UNSUPPORTED_CONSTRUCT, codes::SYNTAX];

#[test]
fn bounded_string_controls_are_checked_at_typed_and_syntax_only_sites() {
    for source in [
        "tokens(input.s, input.s, 1, 1)",
        "tokens(input.s, 'alnum', 257, 1)",
        "take(input.s, input.a)",
        "take(input.s, 16385)",
        "join(['x'], input.s)",
    ] {
        assert!(
            validate_evaluation_source(source, &ResourceLimitProfile::norn_limits_v1()).is_err(),
            "syntax-only admission accepted `{source}`"
        );
    }
    let oversized_separator = format!("join(['x'], '{}')", "-".repeat(257));
    assert!(
        validate_evaluation_source(
            &oversized_separator,
            &ResourceLimitProfile::norn_limits_v1(),
        )
        .is_err(),
        "syntax-only admission accepted an oversized separator"
    );
    assert!(
        validate_unary_evaluation_source(
            "take($, input.a) == 'x'",
            &ResourceLimitProfile::norn_limits_v1(),
        )
        .is_err(),
        "unary syntax-only admission accepted a dynamic cap"
    );
    validate_evaluation_source(
        "take(input.s, 16384)",
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .expect("the inclusive upper cap is admitted");
    validate_evaluation_source("join([], '-')", &ResourceLimitProfile::norn_limits_v1())
        .expect("an empty literal string list is admitted with the builtin's expected type");
}

#[test]
fn bounded_strings_follow_nfc_and_unicode_scalar_boundaries() {
    let input = Value::object([("s", Value::from("cafe\u{301}😀code"))]);
    assert_eq!(
        eval("tokens(input.s, 'alnum', 8, 32)", input.clone()).unwrap(),
        Value::Array(vec![Value::from("caf"), Value::from("code")]),
    );
    assert_eq!(
        eval("take(input.s, 5)", input).unwrap(),
        Value::from("café😀"),
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn year_zero_wire_values_evaluate_as_temporals() {
    use norn_expr::temporal::{canonical_timestamp, validate_date};
    use norn_testkit::hegel::{self, generators::integers};

    hegel::Hegel::new(|tc| {
        let day = tc.draw(integers::<u8>().min_value(1).max_value(29));
        let nanos = tc.draw(integers::<u32>().max_value(999_999_999));
        let date = format!("0000-02-{day:02}");
        validate_date(&date).expect("date accepted by the wire validator");
        let timestamp = canonical_timestamp(&format!("{date}T00:00:00.{nanos:09}+00:01"))
            .expect("timestamp accepted by the wire validator");
        for (source, field, value) in [
            ("date(input.date_a)", "date_a", date),
            ("timestamp(input.timestamp_utc)", "timestamp_utc", timestamp),
        ] {
            admitted(source, &Type::Json);
            let expected = Value::from(value);
            assert_eq!(
                eval(source, Value::object([(field, expected.clone())])).unwrap(),
                expected
            );
        }
    })
    .run();
}

#[test]
fn scientific_literals_are_refused_before_evaluation() {
    for source in [
        "0.00000000000000000000000000001e0",
        "0.00000000000000000000000000001E0",
        "1e0",
        "1e-1",
        "1e+1",
        "input.a + 0.00000000000000000000000000001e0",
        "{amount: 0.00000000000000000000000000001e0}",
    ] {
        refused(source, &Type::Json, OUTSIDE);
    }
    let unary = UnaryTest::compile(">= 0.00000000000000000000000000001e0").unwrap();
    let findings = check_unary_with(&unary, &probe_env(), &Type::Number, &roomy_limits())
        .expect_err("inexact scientific unary cell must not be admitted");
    assert!(
        findings
            .iter()
            .any(|d| d.code == codes::UNSUPPORTED_CONSTRUCT)
    );
    admitted("'1e0'", &Type::text());
    admitted("0.0000000000000000000000000001", &Type::Number);
}

#[test]
fn evaluation_source_validation_reuses_exact_literal_and_structural_bounds() {
    let limits = ResourceLimitProfile::norn_limits_v1();
    assert!(
        validate_evaluation_source(
            "input.record.amount + 0.0000000000000000000000000001",
            &limits
        )
        .is_ok()
    );

    for source in [
        "1e0",
        "input.record.amount + 0.00000000000000000000000000001e0",
    ] {
        let diagnostics = validate_evaluation_source(source, &limits)
            .expect_err("inexact numeric source must be rejected before evaluation");
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == codes::UNSUPPORTED_CONSTRUCT),
            "{source}: {diagnostics:?}"
        );
    }

    let diagnostics = validate_evaluation_source("79228162514264337593543950336", &limits)
        .expect_err("overflowing mantissa must be rejected");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == codes::SYNTAX)
    );

    assert!(validate_evaluation_source("input.record.amount +", &limits).is_err());
    assert!(validate_evaluation_source(&"x".repeat(16_385), &limits).is_err());
}
