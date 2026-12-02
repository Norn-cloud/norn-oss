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

//! `check_expression` under the `norn-expr/4` allowlist against the closed
//! `norn.expr.env/1` environment: accepted expressions
//! with their proved types; must-reject fixtures with stable codes, including
//! every counterexample from both review rounds and the zen adoption review's
//! F2 `o[k] - 1`; and a generated soundness check (every accepted expression
//! evaluates to a value of its checked type on conforming inputs).

use super::support::{
    Model, env_for, fields, name, roomy_limits, slice_bytes, within_slice_limits,
};
use norn_expr::check::{CHECKER_PROFILE, codes};
use norn_expr::{
    ConstructionSource, EnvOptions, EvaluationBudget, Expression, InferredType, Number, Type,
    UnaryTest, Value, ZenTypeEnv, check_expression, check_expression_with,
    check_expression_with_sources, check_unary, check_unary_with,
};
use norn_ir::{ObjectTypeDef, ResourceLimitProfile, TextFormat, TimezonePolicy};

fn check(
    env: &ZenTypeEnv,
    source: &str,
    expected: &Type,
) -> Result<InferredType, Vec<&'static str>> {
    let expr = Expression::compile(source).map_err(|_compile_error| vec![codes::SYNTAX])?;
    check_expression(&expr, env, expected)
        .map_err(|diagnostics| diagnostics.iter().map(|d| d.code).collect())
}

/// A type fixture: checked under a limit profile with unlimited decide fuel,
/// so it tests typing only. The cost bound is tested in `tests/cost.rs` and by
/// the generated soundness checks below, under `norn.limits/1`.
fn accepts(self_type: &str, source: &str, expected: &Type) -> InferredType {
    let expr = Expression::compile(source).unwrap_or_else(|err| panic!("{source}: {err}"));
    check_expression_with(&expr, &env_for(self_type), expected, &roomy_limits())
        .map(norn_expr::CheckedExpression::into_inferred)
        .unwrap_or_else(|diagnostics| {
            let codes: Vec<_> = diagnostics.iter().map(|d| d.code).collect();
            panic!("`{source}` should check, got {codes:?}")
        })
}

fn rejects(self_type: &str, source: &str, expected: &Type, code: &str) {
    match check(&env_for(self_type), source, expected) {
        Ok(ty) => panic!("`{source}` must be rejected with {code}, but checked as {ty}"),
        Err(found) => assert!(
            found.contains(&code),
            "`{source}`: expected {code}, got {found:?}"
        ),
    }
}

fn decimal(scale: u64) -> Type {
    Type::Decimal {
        scale,
        unit: None,
        rounding: norn_ir::Rounding::Refuse,
        currency_source: None,
        per_unit: None,
    }
}

fn temporal_input_env() -> ZenTypeEnv {
    Model::retail()
        .env()
        .bind_input(fields([
            ("date_a", Type::Date),
            ("date_b", Type::Date),
            ("maybe_date", Type::Date.optional()),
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
            ("text", Type::text()),
            ("flag", Type::Bool),
        ]))
        .expect("bind temporal inputs")
}

const SKU: &str = "retail.Sku";
const ORDER: &str = "commerce.SalesOrder";

#[test]
fn profile_and_codes_are_registered() {
    assert_eq!(CHECKER_PROFILE, "norn-zen/7");
    let mut unique = codes::ALL.to_vec();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), codes::ALL.len());
    assert!(codes::ALL.contains(&codes::UNSUPPORTED_CONSTRUCT));
}

#[test]
fn construction_sources_own_every_member_and_use_byte_spans_after_unicode() {
    let expression = Expression::compile("({'label': 'λ', values: [(1), 1.5, (self.stock)]})")
        .expect("construction compiles");
    let env = env_for(SKU);
    let limits = roomy_limits();
    let (checked, construction) =
        check_expression_with_sources(&expression, &env, &Type::Json, &limits)
            .expect("construction checks");
    assert_eq!(
        checked,
        check_expression_with(&expression, &env, &Type::Json, &limits).expect("same legacy check")
    );
    assert_eq!(
        construction,
        Some(ConstructionSource::Record(
            [
                (
                    "label".to_owned(),
                    ConstructionSource::Scalar("'λ'".to_owned()),
                ),
                (
                    "values".to_owned(),
                    ConstructionSource::List(vec![
                        ConstructionSource::Scalar("1".to_owned()),
                        ConstructionSource::Scalar("1.5".to_owned()),
                        ConstructionSource::Scalar("self.stock".to_owned()),
                    ]),
                ),
            ]
            .into_iter()
            .collect()
        ))
    );
}

#[test]
fn construction_sources_preserve_arithmetic_without_claiming_an_integer_proof() {
    let expression = Expression::compile("((1 + 1))").expect("arithmetic compiles");
    let (_, construction) =
        check_expression_with_sources(&expression, &env_for(SKU), &Type::Number, &roomy_limits())
            .expect("arithmetic checks");
    assert_eq!(
        construction,
        Some(ConstructionSource::Scalar("1 + 1".to_owned()))
    );
    let duplicate = Expression::compile("{count: 1, count: 2}").expect("duplicate syntax compiles");
    assert!(
        check_expression_with_sources(&duplicate, &env_for(SKU), &Type::Json, &roomy_limits())
            .is_err()
    );
    let deep = format!("{}true", "not ".repeat(200));
    let expression = Expression::compile(&deep).expect("nested expression compiles");
    let found =
        check_expression_with_sources(&expression, &env_for(SKU), &Type::Bool, &roomy_limits())
            .expect_err("bounds apply before projecting constructions");
    assert!(
        found
            .iter()
            .any(|finding| finding.code == codes::BOUND_DEPTH)
    );
}

#[test]
fn well_typed_expressions_check() {
    let s = |v: &str| InferredType::Const(v.to_owned());
    let cases: &[(&str, &str, Type, InferredType)] = &[
        (SKU, "self.price * 2", decimal(2), InferredType::Number),
        (SKU, "self.price / 2", decimal(2), InferredType::Number),
        (SKU, "-self.price + 1", Type::Number, InferredType::Number),
        (
            SKU,
            "self.status == 'active'",
            Type::Bool,
            InferredType::Bool,
        ),
        (
            SKU,
            "self.stock > 0 and not self.is_taxable",
            Type::Bool,
            InferredType::Bool,
        ),
        (SKU, "self.weight ?? 0", Type::Number, InferredType::Number),
        (SKU, "self.weight == null", Type::Bool, InferredType::Bool),
        (SKU, "upper(self.name)", Type::text(), InferredType::String),
        (
            SKU,
            "self.launched_at",
            Type::text(),
            InferredType::Timestamp,
        ),
        (
            SKU,
            "self.launched_at",
            Type::Timestamp {
                timezone: TimezonePolicy::Utc,
            },
            InferredType::Timestamp,
        ),
        (
            SKU,
            "self.launch_date",
            Type::Json,
            InferredType::Optional(Box::new(InferredType::Date)),
        ),
        (
            SKU,
            "[self.launched_at, self.launched_at]",
            Type::Json,
            InferredType::List(Box::new(InferredType::Timestamp)),
        ),
        (
            SKU,
            "true ? self.launched_at : self.launched_at",
            Type::Json,
            InferredType::Timestamp,
        ),
        (
            SKU,
            "{at: self.launched_at}",
            Type::Json,
            InferredType::Record([(String::from("at"), InferredType::Timestamp)].into()),
        ),
        (SKU, "self['price']", decimal(2), InferredType::Number),
        (SKU, "len(self.name) >= 3", Type::Bool, InferredType::Bool),
        (
            SKU,
            "round(self.price, 1)",
            Type::Number,
            InferredType::Number,
        ),
        (SKU, "'a'", Type::text(), s("a")),
        (
            SKU,
            "self.stock > 0 ? 'in' : 'out'",
            Type::text(),
            InferredType::Enum(vec!["in".into(), "out".into()]),
        ),
        (
            ORDER,
            "self.customer.tier == 'gold'",
            Type::Bool,
            InferredType::Bool,
        ),
        (ORDER, "len(self.lines) > 0", Type::Bool, InferredType::Bool),
        (
            ORDER,
            "sum(map(self.lines, #.amount))",
            decimal(2),
            InferredType::Number,
        ),
        (
            ORDER,
            "count(self.lines, #.quantity > 1)",
            Type::Integer,
            InferredType::Number,
        ),
        (
            ORDER,
            "some(self.lines as line, line.quantity > 1)",
            Type::Bool,
            InferredType::Bool,
        ),
        (
            ORDER,
            "(self.customer.note ?? '') == ''",
            Type::Bool,
            InferredType::Bool,
        ),
        (
            ORDER,
            "map(self.customer.orders, #.customer.email)",
            Type::text().list(),
            InferredType::List(Box::new(InferredType::String)),
        ),
        (
            SKU,
            "{a: 1, b: [self.name]}",
            Type::Json,
            InferredType::Record(
                [
                    ("a".to_owned(), InferredType::Number),
                    (
                        "b".to_owned(),
                        InferredType::List(Box::new(InferredType::String)),
                    ),
                ]
                .into(),
            ),
        ),
    ];
    for (self_type, source, expected, inferred) in cases {
        assert_eq!(
            &accepts(self_type, source, expected),
            inferred,
            "`{source}`"
        );
    }
}

#[test]
fn temporal_kinds_survive_inference_and_comparison_checks() {
    let env = temporal_input_env();
    assert_eq!(
        check(&env, "input.date_a", &Type::text()),
        Ok(InferredType::Date),
        "date values may be projected to JSON string outputs without losing their kind"
    );
    assert_eq!(
        check(&env, "input.timestamp_utc", &Type::text()),
        Ok(InferredType::Timestamp)
    );
    assert_eq!(
        check(
            &env,
            "input.date_a",
            &Type::Text {
                format: Some(TextFormat::Uuid),
            }
        ),
        Err(vec![codes::RESULT_MISMATCH]),
        "temporal JSON string projection does not discard a declared text format"
    );
    assert_eq!(
        check(
            &env,
            "input.flag ? input.date_a : input.date_b",
            &Type::Json
        ),
        Ok(InferredType::Date)
    );
    assert_eq!(
        check(&env, "[input.date_a, input.date_b]", &Type::Json),
        Ok(InferredType::List(Box::new(InferredType::Date)))
    );
    assert_eq!(
        check(&env, "[input.date_a, input.date_b]", &Type::text().list()),
        Ok(InferredType::List(Box::new(InferredType::Date))),
        "a string-shaped output list must not erase semantic element kinds"
    );
    assert_eq!(
        check(
            &env,
            "{date: input.date_a, at: input.timestamp_utc}",
            &Type::Json
        ),
        Ok(InferredType::Record(
            [
                (String::from("at"), InferredType::Timestamp),
                (String::from("date"), InferredType::Date),
            ]
            .into()
        ))
    );
    assert_eq!(
        check(&env, "input.date_a == input.date_b", &Type::Bool),
        Ok(InferredType::Bool)
    );
    assert_eq!(
        check(
            &env,
            "input.timestamp_utc == input.timestamp_offset",
            &Type::Bool
        ),
        Ok(InferredType::Bool),
        "the declared timezone policy does not change timestamp instant equality"
    );

    for source in [
        "input.date_a == input.text",
        "input.date_a == input.timestamp_utc",
        "input.date_a < input.date_b",
        "input.date_a + ''",
        "len(input.timestamp_utc)",
        "input.flag ? input.date_a : input.text",
        "[input.date_a, input.text]",
        "([input.date_a, input.date_b])[0] == input.text",
        "input.maybe_date ?? input.text",
    ] {
        let expression = Expression::compile(source).expect("compile temporal expression");
        let diagnostics = check_expression(&expression, &env, &Type::Json)
            .expect_err("temporal/text mixing or temporal ordering must be refused");
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == codes::TYPE_ERROR),
            "`{source}`: expected a temporal type error, got {diagnostics:?}"
        );
    }
}

#[test]
fn evaluator_compares_same_kind_temporal_wire_values() {
    let env = temporal_input_env();
    let source = "input.date_a == input.date_b and input.timestamp_utc == input.timestamp_offset";
    let expression = Expression::compile(source).expect("compile");
    check_expression(&expression, &env, &Type::Bool).expect("same-kind timestamp equality");
    let context = Value::object([(
        "input",
        Value::object([
            ("date_a", Value::from("2026-02-28")),
            ("date_b", Value::from("2026-02-28")),
            (
                "timestamp_utc",
                Value::from(
                    norn_expr::temporal::canonical_timestamp("2026-01-01T02:00:00+02:00")
                        .expect("canonicalize offset timestamp"),
                ),
            ),
            ("timestamp_offset", Value::from("2026-01-01T00:00:00Z")),
        ]),
    )]);
    let evaluation = expression
        .evaluate(&context, EvaluationBudget::default())
        .expect("evaluate canonical timestamp equality");
    assert_eq!(evaluation.value(), &Value::Bool(true));
}

#[test]
fn empty_lists_need_an_expected_type() {
    accepts(ORDER, "[]", &Type::Integer.list());
    accepts(SKU, "self.stock > 0 ? [] : [1]", &Type::Json);
    rejects(ORDER, "[]", &Type::Json, codes::UNTYPED_EMPTY_LIST);
    rejects(ORDER, "len([])", &Type::Number, codes::UNTYPED_EMPTY_LIST);
}

#[test]
fn enum_results_check_against_literal_unions() {
    let status = Type::enumeration(["active", "discontinued", "draft"]);
    accepts(SKU, "self.status", &status);
    accepts(SKU, "'draft'", &status);
    accepts(SKU, "self.stock > 0 ? 'active' : 'draft'", &status);
    rejects(SKU, "'retired'", &status, codes::RESULT_MISMATCH);
    rejects(SKU, "self.name", &status, codes::RESULT_MISMATCH);
    rejects(
        SKU,
        "self.status == 'retired'",
        &Type::Bool,
        codes::CONSTANT_COMPARISON,
    );
}

#[test]
fn result_must_match_the_expected_type() {
    rejects(SKU, "self.price", &Type::Bool, codes::RESULT_MISMATCH);
    rejects(SKU, "self.name", &Type::Integer, codes::RESULT_MISMATCH);
    rejects(SKU, "self.weight", &decimal(3), codes::RESULT_MISMATCH);
    accepts(SKU, "self.weight", &decimal(3).optional());
    accepts(SKU, "self.launch_date", &Type::Date.optional());
    rejects(SKU, "'2026-01-01'", &Type::Date, codes::RESULT_MISMATCH);
    rejects(
        SKU,
        "self.launched_at",
        &Type::Text {
            format: Some(TextFormat::Uuid),
        },
        codes::RESULT_MISMATCH,
    );
    rejects(
        SKU,
        "'2026-01-01T00:00:00Z'",
        &Type::Timestamp {
            timezone: TimezonePolicy::Utc,
        },
        codes::RESULT_MISMATCH,
    );
    accepts(SKU, "null", &Type::text().optional());
    rejects(SKU, "null", &Type::text(), codes::RESULT_MISMATCH);
    rejects(
        ORDER,
        "map(self.lines, #.quantity)",
        &Type::Bool.list(),
        codes::RESULT_MISMATCH,
    );
}

/// only the identity tuple and the derived facts are readable.
#[test]
fn actor_operand_is_closed() {
    for source in [
        "actor.actorKind == 'user'",
        "actor.subjectId != ''",
        "actor.agentSessionId == null",
        "actor.capability == 'retail.sku.update'",
        "all(actor.roles, # != 'guest')",
        "actor.authMethod == 'oidc'",
        "actor.scope.orgId == 'o1' and (actor.scope.tenantId ?? '') == 't1'",
    ] {
        accepts(SKU, source, &Type::Bool);
    }
    rejects(
        SKU,
        "actor.actorKind == 'robot'",
        &Type::Bool,
        codes::CONSTANT_COMPARISON,
    );
    for source in ["actor.email", "actor.userId", "actor.scope.region"] {
        rejects(SKU, source, &Type::Json, codes::UNKNOWN_MEMBER);
    }
    rejects(SKU, "actor[self.name]", &Type::Json, codes::DYNAMIC_READ);
    rejects(
        SKU,
        "actor.scope.tenantId == 't1'",
        &Type::Bool,
        codes::NULLABLE,
    );
}

/// Zen adoption review F2: upstream strict analysis types `o[k] - 1` as
/// `Number` with no diagnostics, and evaluation fails. Norn rejects it.
#[test]
fn f2_dynamic_key_counterexample_is_rejected() {
    use zen_expression::intellisense::IntelliSense;
    use zen_expression::variable::VariableType;

    let upstream_env = VariableType::from(&serde_json::json!({"o": {"x": "text"}, "k": "x"}));
    let analysis = IntelliSense::new()
        .with_strict(true)
        .analyze("o[k] - 1", &upstream_env);
    assert_eq!(analysis.return_type, VariableType::Number);
    assert_eq!(analysis.diagnostics.len(), 0);

    let model = Model::retail();
    let mut object_types: Vec<ObjectTypeDef> = model.object_types.clone();
    object_types.push(
        serde_json::from_value(serde_json::json!({
            "name": "probe.O",
            "properties": [{ "id": "x", "type": { "kind": "text" } }]
        }))
        .expect("probe type"),
    );
    let defs = norn_expr::EntityDefinitions {
        property_types: &model.property_types,
        interfaces: &model.interfaces,
        object_types: &object_types,
        extensions: &model.extensions,
    };
    let env = ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default())
        .expect("env")
        .bind_input(fields([
            ("o", Type::Record("probe.O".into())),
            ("k", Type::text()),
        ]))
        .expect("input");
    assert_eq!(
        check(&env, "input.o[input.k] - 1", &Type::Number),
        Err(vec![codes::DYNAMIC_READ])
    );
    let found = check(&env, "o[k] - 1", &Type::Number).expect_err("must reject");
    assert!(found.contains(&codes::UNKNOWN_VARIABLE), "{found:?}");
    assert_eq!(
        check(&env, "input.o['x'] - 1", &Type::Number),
        Err(vec![codes::TYPE_ERROR])
    );
}

/// Every counterexample from review rounds 1 and 2 of PR.
#[test]
fn review_counterexamples_are_rejected() {
    use codes::*;
    let cases: &[(&str, &str)] = &[
        ("string(actor)", UNSUPPORTED_CONSTRUCT),
        ("number('x')", UNSUPPORTED_CONSTRUCT),
        ("number(self.name)", UNSUPPORTED_CONSTRUCT),
        ("(actor.actorKind == 'user' ? {a: 1} : {}).a + 1", NULLABLE),
        // Removed legacy date methods and d() registry entries fail to compile.
        ("self.launched_at.year()", SYNTAX),
        ("d(self.name, 'UTC').year()", SYNTAX),
        ("`${self.order_lines}`", UNSUPPORTED_CONSTRUCT),
        ("`${self.name}`", UNSUPPORTED_CONSTRUCT),
        ("[[], [{a: 1}]]", UNTYPED_EMPTY_LIST),
        (
            "(self.stock > 0 ? {a: []} : {a: [{b: 1}]}).a",
            UNTYPED_EMPTY_LIST,
        ),
        ("d('UTC', 'UTC')", SYNTAX),
        ("d('2024-02-29', 'UTC').add('1y').year()", SYNTAX),
        ("d('2026-03-29 02:30:00', 'Europe/Berlin').hour()", SYNTAX),
        ("values(null)", UNSUPPORTED_CONSTRUCT),
        ("merge([null])", UNSUPPORTED_CONSTRUCT),
        ("mergeDeep([{a: 1}, null])", UNSUPPORTED_CONSTRUCT),
        ("keys(self)", UNSUPPORTED_CONSTRUCT),
        ("self.name[0:100]", UNSUPPORTED_CONSTRUCT),
        ("self.order_lines[0]", INDEX),
        ("[1..2]", UNSUPPORTED_CONSTRUCT),
        ("{a: [1..2]}", UNSUPPORTED_CONSTRUCT),
        ("[d(self.launched_at, 'UTC')]", SYNTAX),
        ("{a: d(self.launched_at, 'UTC')}", SYNTAX),
        ("rand(10)", SYNTAX),
        ("d()", SYNTAX),
        ("date()", SYNTAX),
        ("matches(self.name, '^W')", UNSUPPORTED_CONSTRUCT),
        ("max([1, self.price])", UNSUPPORTED_CONSTRUCT),
        (
            "avg(map(self.order_lines, #.quantity))",
            UNSUPPORTED_CONSTRUCT,
        ),
        ("self.stock % 2", UNSUPPORTED_CONSTRUCT),
        ("self.stock ^ 2", UNSUPPORTED_CONSTRUCT),
        ("a = 1; a", UNSUPPORTED_CONSTRUCT),
        ("$root.self.price", UNSUPPORTED_CONSTRUCT),
        ("round(self.price, self.stock)", TYPE_ERROR),
        ("round(self.price, 29)", TYPE_ERROR),
        ("'a' + 1", TYPE_ERROR),
    ];
    for (source, code) in cases {
        rejects(SKU, source, &Type::Json, code);
    }
}

/// One accept/reject pair (or more) per checker rule,
/// each rejection with its stable code.
#[test]
fn every_rule_has_positive_and_negative_fixtures() {
    use codes::*;
    let accepted: &[(&str, &str, Type)] = &[
        // literals
        (SKU, "null", Type::text().optional()),
        (SKU, "true", Type::Bool),
        (SKU, "1.25", decimal(2)),
        (SKU, "'x'", Type::text()),
        (SKU, "[1, 2]", Type::Number.list()),
        (SKU, "{a: 'x', b: [true]}", Type::Json),
        // field select, by name and by literal key
        (SKU, "self.price", decimal(2)),
        (SKU, "self['stock']", Type::Integer),
        (SKU, "({a: 1}).a", Type::Number),
        // index into a list literal, in bounds
        (SKU, "[self.name, 'x'][1]", Type::text()),
        (SKU, "([1, 2, 3])[2]", Type::Number),
        (SKU, "[[1], [2, 3]][0]", Type::Number.list()),
        // null coalescing
        (SKU, "self.weight ?? 0", Type::Number),
        (SKU, "(actor.agentSessionId ?? '') + '!'", Type::text()),
        // operators
        (SKU, "self.price * 2 - self.stock / 4", Type::Number),
        (SKU, "self.name + ' ' + self.sku_code", Type::text()),
        (SKU, "self.stock >= 0 and not self.is_taxable", Type::Bool),
        (SKU, "self.status != 'draft'", Type::Bool),
        (SKU, "self.stock > 0 ? 'a' : 'b'", Type::text()),
        // membership and ranges
        (SKU, "self.status in ['draft', 'active']", Type::Bool),
        (SKU, "self.status not in ['draft']", Type::Bool),
        (SKU, "'admin' in actor.roles", Type::Bool),
        (SKU, "self.stock in [1, 2, 3]", Type::Bool),
        (SKU, "self.is_taxable in [true]", Type::Bool),
        (SKU, "self.stock in [0..10]", Type::Bool),
        (SKU, "self.price in (0..self.stock]", Type::Bool),
        (SKU, "self.stock not in [0..10)", Type::Bool),
        (
            ORDER,
            "some(self.lines, #.quantity in [1..(self.customer.tier == 'gold' ? 9 : 3)])",
            Type::Bool,
        ),
    ];
    for (self_type, source, expected) in accepted {
        accepts(self_type, source, expected);
    }
    let rejected: &[(&str, &str)] = &[
        // literals
        ("[1, 'x']", TYPE_ERROR),
        ("[]", UNTYPED_EMPTY_LIST),
        ("{a: 1, a: 2}", TYPE_ERROR),
        // field select
        ("self.nope", UNKNOWN_MEMBER),
        // `$` is bound only in a unary test.
        ("$ > 1", UNKNOWN_VARIABLE),
        ("({a: 1}).b", UNKNOWN_MEMBER),
        ("self[self.name]", DYNAMIC_READ),
        // index: only a literal in-bounds index into a list literal
        ("[1, 2][2]", INDEX),
        ("[1, 2][-1]", INDEX),
        ("[1, 2][0.5]", INDEX),
        ("[1, 2][self.stock]", INDEX),
        ("actor.roles[0]", INDEX),
        ("map(self.order_lines, #.quantity)[0]", INDEX),
        ("self.name[0]", UNSUPPORTED_CONSTRUCT),
        ("[1]['0']", INDEX),
        ("actor.roles['0']", INDEX),
        // zen's strict analysis types every index read as nullable, so the
        // cross-check rejects an index result used as an operand.
        ("[1, 2, 3][2] + 1", UPSTREAM),
        // null coalescing
        ("self.price ?? 0", TYPE_ERROR),
        ("self.weight ?? 'x'", TYPE_ERROR),
        ("self.weight + 1", NULLABLE),
        // operators
        ("self.name + 1", TYPE_ERROR),
        ("1 + self.name", TYPE_ERROR),
        ("self.name - 'x'", TYPE_ERROR),
        ("self.is_taxable + self.is_taxable", TYPE_ERROR),
        ("self.name < 'x'", TYPE_ERROR),
        ("self.stock == 'x'", TYPE_ERROR),
        ("self.stock and true", TYPE_ERROR),
        ("self.stock % 2", UNSUPPORTED_CONSTRUCT),
        // membership and ranges
        ("self.status in ['retired']", CONSTANT_COMPARISON),
        ("self.stock in []", CONSTANT_COMPARISON),
        ("self.stock in ['1']", TYPE_ERROR),
        ("self.name in [1..2]", TYPE_ERROR),
        ("self.stock in [1..self.name]", TYPE_ERROR),
        ("self.weight in [1, 2]", NULLABLE),
        ("self.stock in [1..self.weight]", NULLABLE),
        ("'a' in {a: 1}", TYPE_ERROR),
        ("[1] in [[1]]", TYPE_ERROR),
        ("[1..2]", UNSUPPORTED_CONSTRUCT),
        ("self.stock > 0 ? [1..2] : [3..4]", UNSUPPORTED_CONSTRUCT),
        (
            "d(self.launched_at, 'UTC') in [d(self.launched_at, 'UTC')..d(self.launched_at, 'UTC')]",
            SYNTAX,
        ),
    ];
    for (source, code) in rejected {
        rejects(SKU, source, &Type::Json, code);
    }
}

/// `#` closures. `one` and `flatMap` are total on a
/// boolean (resp. non-null list) body and are admitted in `norn-expr/4`;
/// nested closures bind `#` to the innermost element.
#[test]
fn closures_type_check() {
    use codes::*;
    let accepted: &[(&str, &str, Type, InferredType)] = &[
        (
            ORDER,
            "one(self.lines, #.quantity > 1)",
            Type::Bool,
            InferredType::Bool,
        ),
        (
            ORDER,
            "flatMap(self.lines, [#.quantity, #.amount])",
            Type::Number.list(),
            InferredType::List(Box::new(InferredType::Number)),
        ),
        (
            ORDER,
            "flatMap(self.lines as l, map(l.item.order_lines, #.quantity))",
            Type::Number.list(),
            InferredType::List(Box::new(InferredType::Number)),
        ),
        (
            ORDER,
            "some(self.customer.orders, all(#.lines, #.quantity > 0))",
            Type::Bool,
            InferredType::Bool,
        ),
        (
            ORDER,
            "map(self.lines as l, count(actor.roles, # == l.item.name))",
            Type::Number.list(),
            InferredType::List(Box::new(InferredType::Number)),
        ),
    ];
    for (self_type, source, expected, inferred) in accepted {
        assert_eq!(
            &accepts(self_type, source, expected),
            inferred,
            "`{source}`"
        );
    }
    // `flatMap` splices one level: the result is `map`'s element type.
    let InferredType::List(nested) =
        accepts(ORDER, "map(self.customer.orders, #.lines)", &Type::Json)
    else {
        panic!("map of a list is a list");
    };
    assert_eq!(
        accepts(ORDER, "flatMap(self.customer.orders, #.lines)", &Type::Json),
        *nested
    );
    let rejected: &[(&str, &str)] = &[
        ("one(self.lines, #.quantity)", TYPE_ERROR),
        ("flatMap(self.lines, #.quantity)", TYPE_ERROR),
        ("flatMap(self.lines, #.order)", NULLABLE),
        ("map(self.lines, #.order)", NULLABLE),
        ("filter(self.customer.note, # == 'x')", NULLABLE),
        ("some(self.number, # == 'x')", TYPE_ERROR),
        ("some(self.lines, #.nope)", UNKNOWN_MEMBER),
        ("all(self.lines, 1)", TYPE_ERROR),
        ("#", UNKNOWN_VARIABLE),
        ("map(self.lines, line.quantity)", UNKNOWN_VARIABLE),
    ];
    for (source, code) in rejected {
        rejects(ORDER, source, &Type::Json, code);
    }
}

/// acceptance: a deliberately ill-typed guard is rejected with a stable
/// code and the span of the offending operand.
#[test]
fn ill_typed_guard_is_rejected_with_a_stable_code() {
    let env = env_for(SKU);
    let expr = Expression::compile("self.stock > 0 and self.name").expect("compile");
    let diagnostics = check_expression(&expr, &env, &Type::Bool).expect_err("reject");
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code, "expr.type.error");
    assert_eq!(diagnostics[0].span, (19, 28));
}

#[test]
fn nullability_is_enforced() {
    rejects(SKU, "self.weight + 1", &Type::Number, codes::NULLABLE);
    rejects(SKU, "self.weight > 1", &Type::Bool, codes::NULLABLE);
    rejects(SKU, "len(self.launch_date)", &Type::Number, codes::NULLABLE);
    rejects(SKU, "self.price ?? 0", &Type::Number, codes::TYPE_ERROR);
    rejects(SKU, "self.weight ?? 'none'", &Type::Json, codes::TYPE_ERROR);
    rejects(
        SKU,
        "self.price == null",
        &Type::Bool,
        codes::CONSTANT_COMPARISON,
    );
    accepts(SKU, "(self.weight ?? 0) > 1", &Type::Bool);
    // An optional to-one link is a nullable read.
    rejects(
        ORDER,
        "map(self.lines, #.order.number)",
        &Type::Json,
        codes::NULLABLE,
    );
}

#[test]
fn dynamic_and_unknown_reads_are_rejected() {
    rejects(SKU, "self[self.name]", &Type::Json, codes::DYNAMIC_READ);
    rejects(SKU, "self.nope", &Type::Json, codes::UNKNOWN_MEMBER);
    rejects(SKU, "zzz + 1", &Type::Number, codes::UNKNOWN_VARIABLE);
    rejects(SKU, "self.attributes", &Type::Json, codes::OPAQUE_READ);
    rejects(
        SKU,
        "self.attributes.color == 'red'",
        &Type::Bool,
        codes::OPAQUE_READ,
    );
    rejects(SKU, "self", &Type::Json, codes::OPAQUE_READ);
}

#[test]
fn links_traverse_only_to_the_link_depth() {
    accepts(
        ORDER,
        "map(self.customer.orders, #.customer.email)",
        &Type::text().list(),
    );
    rejects(
        ORDER,
        "map(self.customer.orders, len(#.customer.orders))",
        &Type::Json,
        codes::UNKNOWN_MEMBER,
    );
    let model = Model::retail();
    let shallow =
        ZenTypeEnv::from_artifact_set(&model.definitions(), EnvOptions { max_link_depth: 1 })
            .expect("env")
            .bind_self(&name(ORDER))
            .expect("self");
    assert!(check(&shallow, "self.customer.email", &Type::text()).is_ok());
    assert_eq!(
        check(&shallow, "len(self.customer.orders)", &Type::Json),
        Err(vec![codes::UNKNOWN_MEMBER])
    );
}

#[test]
fn diagnostics_carry_spans() {
    let env = env_for(SKU);
    let expr = Expression::compile("1 + self.nope").expect("compile");
    let diagnostics = check_expression(&expr, &env, &Type::Number).expect_err("reject");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, codes::UNKNOWN_MEMBER);
    assert_eq!(diagnostics[0].span, (4, 13));
}

// ---------------------------------------------------------------------------
// Generated soundness check
// ---------------------------------------------------------------------------

fn conforms(value: &Value, ty: &InferredType) -> bool {
    match (ty, value) {
        (InferredType::Optional(_) | InferredType::Null, Value::Null) => true,
        (InferredType::Optional(inner), value) => conforms(value, inner),
        (InferredType::Bool, Value::Bool(_)) | (InferredType::Number, Value::Number(_)) => true,
        (InferredType::String, Value::String(_)) => true,
        (InferredType::Date, Value::String(found)) => {
            norn_expr::temporal::validate_date(found).is_ok()
        }
        (InferredType::Timestamp, Value::String(found)) => {
            norn_expr::temporal::canonical_timestamp(found)
                .is_ok_and(|canonical| canonical == *found)
        }
        (InferredType::Const(expected), Value::String(found)) => expected == found,
        (InferredType::Enum(values), Value::String(found)) => values.contains(found),
        (InferredType::List(item), Value::Array(items)) => items.iter().all(|v| conforms(v, item)),
        (InferredType::Record(fields), Value::Object(entries)) => {
            entries.len() == fields.len()
                && entries
                    .iter()
                    .all(|(k, v)| fields.get(k).is_some_and(|t| conforms(v, t)))
        }
        _ => false,
    }
}

fn contexts() -> Vec<Value> {
    let num = |text: &str| Value::Number(text.parse::<Number>().expect("number"));
    let line = |quantity: i64, amount: &str| {
        Value::object([
            ("quantity", Value::from(quantity)),
            ("amount", num(amount)),
            ("order", Value::Null),
            (
                "item",
                Value::object([
                    ("sku_code", Value::from("SKU-1")),
                    ("name", Value::from("Widget")),
                    ("order_lines", Value::Array(Vec::new())),
                ]),
            ),
        ])
    };
    let sku = |name: &str,
               price: &str,
               weight: Value,
               stock: i64,
               lines: Vec<Value>,
               session: Value,
               roles: Vec<Value>| {
        Value::object([
            (
                "self",
                Value::object([
                    ("sku_code", Value::from("SKU-1")),
                    ("name", Value::from(name)),
                    ("price", num(price)),
                    ("weight", weight),
                    ("status", Value::from("draft")),
                    ("launched_at", Value::from("2024-02-29T00:00:00Z")),
                    ("launch_date", Value::Null),
                    ("shelf_life", Value::from("PT1S")),
                    ("is_taxable", Value::Bool(stock > 0)),
                    ("stock", Value::from(stock)),
                    ("order_lines", Value::Array(lines)),
                ]),
            ),
            (
                "actor",
                Value::object([
                    ("actorKind", Value::from("system")),
                    ("subjectId", Value::from("")),
                    ("agentSessionId", session),
                    ("capability", Value::from("c")),
                    ("roles", Value::Array(roles)),
                    ("authMethod", Value::from("token")),
                    (
                        "scope",
                        Value::object([("orgId", Value::from("o")), ("tenantId", Value::Null)]),
                    ),
                ]),
            ),
        ])
    };
    let mut contexts = vec![
        sku("", "0", Value::Null, 0, Vec::new(), Value::Null, Vec::new()),
        sku(
            "Widget",
            "-12.50",
            num("0.001"),
            3,
            vec![line(1, "0.10"), line(5, "-3")],
            Value::from("s1"),
            vec![Value::from("admin"), Value::from("")],
        ),
        sku(
            "  ümlaut ",
            "79228162514264.337593543950335",
            num("0"),
            -1,
            vec![line(0, "0")],
            Value::from(""),
            vec![Value::from("x")],
        ),
    ];
    if let Some(Value::Object(root)) = contexts.get_mut(1)
        && let Some(Value::Object(self_value)) = root.get_mut("self")
    {
        self_value.insert("launch_date".to_owned(), Value::from("2024-02-29"));
    }
    let many_lines = (0..1_000)
        .map(|i| line(i % 7, if i % 2 == 0 { "1.5" } else { "-2" }))
        .collect();
    // `ΐ` is 2 bytes and upper-cases to 3 characters, 6 bytes: the worst
    // case of `upper`.
    let long_name = "\u{390}".repeat(40_000);
    let many_roles = (0..40_000)
        .map(|i| Value::from(if i % 3 == 0 { "admin" } else { "" }))
        .collect();
    let edges = [
        sku(
            "Widget",
            "1",
            num("2"),
            5,
            many_lines,
            Value::from("s"),
            vec![Value::from("admin")],
        ),
        sku(
            &long_name,
            "1",
            Value::Null,
            1,
            vec![line(2, "1")],
            Value::from(long_name.as_str()),
            vec![Value::from(long_name.as_str())],
        ),
        sku(
            "x",
            "1",
            Value::Null,
            0,
            Vec::new(),
            Value::Null,
            many_roles,
        ),
    ];
    for edge in &edges {
        assert!(
            within_slice_limits(edge),
            "an edge context must be a conforming slice ({} bytes)",
            slice_bytes(edge)
        );
    }
    contexts.extend(edges);
    contexts
}

/// Candidate expressions generated from the grammar (and deliberately from
/// ill-typed combinations of it). Every one the checker accepts must evaluate
/// to a value conforming to its inferred type on every conforming context,
/// and use at most its static cost estimate: evaluated under a
/// budget of exactly the estimate, it never exhausts it, also on the
/// max-cardinality edge contexts.
#[test]
fn generated_accepted_expressions_are_total_and_typed() {
    let atoms = [
        // numbers
        "self.price",
        "self.stock",
        "0",
        "-1.5",
        "(self.weight ?? 0)",
        "len(self.name)",
        "len(self.order_lines)",
        "sum(map(self.order_lines, #.quantity))",
        "count(self.order_lines, #.quantity > 1)",
        "abs(self.price)",
        "round(self.price, 2)",
        "floor(self.price)",
        "ceil(self.stock)",
        "trunc(self.price)",
        // strings
        "self.name",
        "'x'",
        "self.status",
        "actor.actorKind",
        "self.launch_date",
        "lower(self.name)",
        "upper(self.sku_code)",
        "trim(self.name)",
        "(actor.agentSessionId ?? '')",
        "self.launched_at",
        // bools
        "self.is_taxable",
        "true",
        "self.weight == null",
        "actor.agentSessionId != null",
        "startsWith(self.name, 'W')",
        "self.status in ['draft', 'active']",
        "'admin' in actor.roles",
        "self.stock in [0..3)",
        "self.price not in (self.stock..1]",
        "endsWith(self.name, actor.subjectId)",
        "contains(self.name, 'id')",
        "some(self.order_lines, #.quantity > 1)",
        "all(actor.roles, # != '')",
        "none(actor.roles as r, r == 'admin')",
        "one(self.order_lines, #.quantity > 1)",
        "flatMap(self.order_lines, [#.quantity, #.amount])",
        "flatMap(self.order_lines as l, map(actor.roles, l.quantity))",
        // lists, records, nullables
        "actor.roles",
        "map(self.order_lines, #.amount)",
        "filter(self.order_lines, #.quantity > 0)",
        "[1, self.stock]",
        "[self.name, 'y']",
        "[self.name, 'y'][1]",
        "[[1], [self.stock, 2]][1]",
        "['draft', 'active']",
        "[0, self.price]",
        "[true]",
        "{a: self.stock}",
        "self.weight",
        "null",
    ];
    let binary = [
        "+", "-", "*", "==", "!=", "<", ">=", "and", "or", "??", "in", "not in",
    ];
    let mut candidates: Vec<String> = Vec::new();
    for a in atoms {
        candidates.push(a.to_owned());
        candidates.push(format!("-{a}"));
        candidates.push(format!("not {a}"));
        for f in ["len", "lower", "abs", "sum", "floor"] {
            candidates.push(format!("{f}({a})"));
        }
        candidates.push(format!("map(actor.roles, {a})"));
        candidates.push(format!("filter(self.order_lines, {a})"));
        for b in atoms {
            for op in binary {
                candidates.push(format!("({a}) {op} ({b})"));
            }
            candidates.push(format!("self.is_taxable ? ({a}) : ({b})"));
            candidates.push(format!("[{a}, {b}]"));
            candidates.push(format!("startsWith({a}, {b})"));
            candidates.push(format!("({a}) in [({b})..10]"));
            candidates.push(format!("({a}) in (-1..({b}))"));
            candidates.push(format!("[{a}, {b}][1]"));
        }
    }
    // Candidates are independent: workers check interleaved slices, each with
    // its own environment, and the totals are order-independent.
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let (accepted, rejected, peak, admitted) = std::thread::scope(|scope| {
        // Spawn every worker before joining any, so they run concurrently.
        let mut handles = Vec::with_capacity(workers);
        for worker in 0..workers {
            let sources: Vec<&str> = candidates
                .iter()
                .skip(worker)
                .step_by(workers)
                .map(String::as_str)
                .collect();
            handles.push(scope.spawn(move || check_generated(&sources)));
        }
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .fold(
                (0, 0, 0, std::collections::BTreeSet::new()),
                |(accepted, rejected, peak, mut admitted), (a, r, p, more)| {
                    admitted.extend(more);
                    (accepted + a, rejected + r, peak.max(p), admitted)
                },
            )
    });
    assert!(
        peak > 100_000,
        "the edge contexts should drive some admitted expression near the budget (peak {peak})"
    );
    let missing = [
        "(self.name) + ('x')",
        "(actor.actorKind) + (self.status)",
        "(self.stock) in ([0, self.price])",
        "(self.status) in (['draft', 'active'])",
        "(self.name) not in (actor.roles)",
        "(self.is_taxable) in ([true])",
        "(self.price) in [(self.stock)..10]",
        "(len(self.name)) in (-1..(self.stock))",
        "[self.name, 'y'][1]",
        "[self.price, len(self.name)][1]",
        "self.is_taxable ? ([self.name, 'y'][1]) : (self.status)",
        "(one(self.order_lines, #.quantity > 1)) or (self.is_taxable)",
        "len(flatMap(self.order_lines, [#.quantity, #.amount]))",
        "sum(flatMap(self.order_lines, [#.quantity, #.amount]))",
    ]
    .into_iter()
    .filter(|sample| !admitted.contains(*sample))
    .collect::<Vec<_>>();
    assert_eq!(missing.len(), 0, "not admitted: {missing:?}");
    assert!(accepted > 1_000, "only {accepted} accepted");
    assert!(rejected > 1_000, "only {rejected} rejected");
}

/// Checks and evaluates `sources` for [`generated_accepted_expressions_are_total_and_typed`]:
/// accepted and rejected counts, peak units used and the admitted sources.
fn check_generated(sources: &[&str]) -> (usize, usize, u64, std::collections::BTreeSet<String>) {
    let env = env_for(SKU);
    let contexts = contexts();
    let limits = ResourceLimitProfile::norn_limits_v1();
    let (mut accepted, mut rejected) = (0_usize, 0_usize);
    let mut peak = 0_u64;
    let mut admitted = std::collections::BTreeSet::new();
    for &source in sources {
        let expr = Expression::compile(source).unwrap_or_else(|err| panic!("{source}: {err}"));
        let Ok(checked) = check_expression_with(&expr, &env, &Type::Json, &limits) else {
            rejected += 1;
            continue;
        };
        accepted += 1;
        admitted.insert(source.to_owned());
        let bound = checked.cost().units();
        assert!(bound <= limits.decide.fuel_units);
        let inferred = checked.inferred();
        for context in &contexts {
            let evaluation = expr
                .evaluate(context, EvaluationBudget::new(bound))
                .unwrap_or_else(|err| {
                    panic!("accepted `{source}` (estimate {bound}) failed at runtime: {err}")
                });
            assert!(evaluation.units_used() <= bound);
            peak = peak.max(evaluation.units_used());
            let value = evaluation.into_value();
            assert!(
                conforms(&value, inferred),
                "accepted `{source}` returned {value:?}, checked as {inferred}"
            );
        }
    }
    (accepted, rejected, peak, admitted)
}

fn check_test(self_type: &str, source: &str, subject: &Type) -> Result<(), Vec<&'static str>> {
    let test = UnaryTest::compile(source).map_err(|_compile_error| vec![codes::SYNTAX])?;
    check_unary_with(&test, &env_for(self_type), subject, &roomy_limits())
        .map(|_| ())
        .map_err(|diagnostics| diagnostics.iter().map(|d| d.code).collect())
}

fn status() -> Type {
    Type::enumeration(["active", "discontinued", "draft"])
}

#[test]
fn unary_tests_check_against_the_subject_type() {
    let accepted: &[(&str, Type)] = &[
        // The wildcard: an empty cell is skipped by the engine.
        ("", Type::Json),
        // Comparison operators compare `$`.
        ("> 10000", decimal(2)),
        ("<= self.price", Type::Number),
        ("!= 0", Type::Integer),
        ("== 'x'", Type::text()),
        ("> 5 and < 10", Type::Number),
        ("> 10, < -5", Type::Number),
        // A bare value is an equality test.
        ("5", Type::Number),
        ("-1.5", Type::Number),
        ("self.stock * 2", Type::Number),
        ("'gold'", Type::text()),
        ("'draft', 'active'", status()),
        ("self.status", status()),
        ("true", Type::Bool),
        ("self.is_taxable", Type::Bool),
        // A list or range is a membership test.
        ("[1..5]", Type::Integer),
        ("(0..self.stock]", Type::Number),
        ("[1, 2, 3]", Type::Number),
        ("['draft', 'active']", status()),
        ("not in ['draft']", status()),
        ("in actor.roles", Type::text()),
        ("map(self.order_lines, #.quantity)", Type::Integer),
        // `null` tests a nullable subject.
        ("null", decimal(3).optional()),
        ("!= null", Type::text().optional()),
        // A boolean-valued part is used as is.
        ("$ > 5 and $ < 10", Type::Number),
        ("($ ?? 0) > 5", Type::Number.optional()),
        ("$ == 0 or $ > 0", Type::Number),
        ("$ == null or self.stock > 0", Type::Number.optional()),
        ("len($) > 3", Type::text()),
        ("startsWith($, 'W'), endsWith($, 'x')", Type::text()),
        ("contains(lower($), 'id')", Type::text()),
        ("some($, # > 10 and # < 20)", Type::Number.list()),
        ("count($, # == 'admin') == 1", Type::text().list()),
        (
            "one($, #.quantity > 1)",
            Type::Record("commerce.OrderLine".into()).list(),
        ),
        ("$.quantity > 1", Type::Record("commerce.OrderLine".into())),
        ("$", Type::Bool),
        ("not $", Type::Bool),
        ("$ in [1..3] or self.stock > 0", Type::Number),
        ("self.stock > 0 and $ != 'x'", Type::text()),
    ];
    for (source, subject) in accepted {
        if let Err(codes) = check_test(SKU, source, subject) {
            panic!("`{source}` against `{subject}` should check, got {codes:?}");
        }
    }
}

/// Every excluded unary construct, with its stable code.
#[test]
fn unary_tests_outside_the_profile_are_rejected() {
    use codes::*;
    let cases: &[(&str, Type, &str)] = &[
        // Nullable subjects must be handled explicitly.
        ("> 5", Type::Number.optional(), NULLABLE),
        ("'x'", Type::text().optional(), NULLABLE),
        ("[1..5]", Type::Number.optional(), NULLABLE),
        ("len($) > 0", Type::text().optional(), NULLABLE),
        // Operand types.
        ("> 'a'", Type::text(), TYPE_ERROR),
        ("< 5", Type::text(), TYPE_ERROR),
        ("'5'", Type::Number, TYPE_ERROR),
        ("5", Type::Bool, TYPE_ERROR),
        ("[1..5]", Type::text(), TYPE_ERROR),
        ("[1, 2]", Type::text(), TYPE_ERROR),
        ("in 'abc'", Type::text(), TYPE_ERROR),
        ("self.name", Type::Number, TYPE_ERROR),
        ("$ + 'a'", Type::Number, TYPE_ERROR),
        ("len($)", Type::Number, TYPE_ERROR),
        ("some($, # > 1)", Type::Number, TYPE_ERROR),
        (
            "$.quantity",
            Type::Record("commerce.OrderLine".into()),
            TYPE_ERROR,
        ),
        // Always-constant tests.
        ("'retired'", status(), CONSTANT_COMPARISON),
        ("'retired', 'draft'", status(), CONSTANT_COMPARISON),
        ("['retired']", status(), CONSTANT_COMPARISON),
        ("null", Type::Number, CONSTANT_COMPARISON),
        ("[]", Type::Number, CONSTANT_COMPARISON),
        // Reads.
        (
            "$.nope > 1",
            Type::Record("commerce.OrderLine".into()),
            UNKNOWN_MEMBER,
        ),
        ("$ == 1", Type::Json, OPAQUE_READ),
        ("> 1", Type::Json, OPAQUE_READ),
        ("$[0] == 1", Type::Number.list(), INDEX),
        ("$['a'] == 1", Type::Number.list(), INDEX),
        ("> x", Type::Number, UNKNOWN_VARIABLE),
        // Constructs outside the allowlist.
        ("5 % 2", Type::Number, UNSUPPORTED_CONSTRUCT),
        ("2 ^ 3", Type::Number, UNSUPPORTED_CONSTRUCT),
        ("max([3, 5, 8])", Type::Number, UNSUPPORTED_CONSTRUCT),
        ("rand(100) >= 0", Type::Bool, SYNTAX),
        ("matches($, '[0-9]+')", Type::text(), UNSUPPORTED_CONSTRUCT),
        ("`a ${$}`", Type::text(), UNSUPPORTED_CONSTRUCT),
        ("$[0:5] == 'sample'", Type::text(), UNSUPPORTED_CONSTRUCT),
        ("string(true)", Type::text(), UNSUPPORTED_CONSTRUCT),
        ("number('1')", Type::Number, UNSUPPORTED_CONSTRUCT),
        ("bool('true')", Type::Bool, UNSUPPORTED_CONSTRUCT),
        ("d($).year() == 2024", Type::text(), SYNTAX),
        ("$root.self.stock > 1", Type::Number, UNSUPPORTED_CONSTRUCT),
        (
            "{quantity: 1, amount: 2}",
            Type::Record("commerce.OrderLine".into()),
            TYPE_ERROR,
        ),
        (
            "len(keys($)) > 0",
            Type::Record("commerce.OrderLine".into()),
            UNSUPPORTED_CONSTRUCT,
        ),
    ];
    for (source, subject, code) in cases {
        match check_test(SKU, source, subject) {
            Ok(()) => panic!("`{source}` against `{subject}` must be rejected with {code}"),
            Err(found) => assert!(
                found.contains(code),
                "`{source}` against `{subject}`: expected {code}, got {found:?}"
            ),
        }
    }
    // Only the empty cell is the wildcard; zen does not parse these.
    for source in [" ", "-", "> > 1", "[1..", "'open"] {
        assert!(UnaryTest::compile(source).is_err(), "`{source}` compiled");
    }
}

/// The implicit `$` has no source span; its findings take the part's span.
#[test]
fn unary_diagnostics_carry_the_part_span() {
    let test = UnaryTest::compile("'a', > 5").expect("compile");
    let diagnostics =
        check_unary(&test, &env_for(SKU), &Type::Number.optional()).expect_err("reject");
    let spans: Vec<(&str, (u32, u32))> = diagnostics.iter().map(|d| (d.code, d.span)).collect();
    assert!(spans.contains(&(codes::NULLABLE, (5, 8))), "{spans:?}");
    assert!(spans.iter().all(|(_, span)| *span != (0, 0)), "{spans:?}");
}

/// Subjects of every admitted kind, with conforming values.
fn subjects() -> Vec<(Type, Vec<Value>)> {
    let num = |text: &str| Value::Number(text.parse::<Number>().expect("number"));
    let strings = |values: &[&str]| values.iter().map(|v| Value::from(*v)).collect::<Vec<_>>();
    vec![
        (
            Type::Number,
            vec![
                num("0"),
                num("-12.5"),
                num("3"),
                num("79228162514264.337593543950335"),
            ],
        ),
        (
            Type::text(),
            vec![
                Value::from(""),
                Value::from("draft"),
                Value::from("  Widget "),
                Value::from("ümlaut"),
                // A max-size subject: `ΐ` upper-cases from 2 to 6 bytes.
                Value::from("\u{390}".repeat(100_000)),
            ],
        ),
        (status(), strings(&["draft", "active", "discontinued"])),
        (Type::Bool, vec![Value::Bool(true), Value::Bool(false)]),
        (
            Type::Number.optional(),
            vec![Value::Null, num("2"), num("-1")],
        ),
        (
            Type::text().optional(),
            vec![Value::Null, Value::from("draft"), Value::from("")],
        ),
        (
            Type::Number.list(),
            vec![
                Value::Array(Vec::new()),
                Value::Array(vec![num("1"), num("15")]),
                Value::Array(vec![num("7"); 100_000]),
            ],
        ),
        (
            Type::text().list(),
            vec![
                Value::Array(Vec::new()),
                Value::Array(strings(&["admin", "x"])),
                Value::Array(vec![Value::from(""); 60_000]),
            ],
        ),
    ]
}

/// Candidate unary tests generated from the grammar (and deliberately from
/// ill-typed combinations of it). Every test the checker accepts against a
/// subject type must evaluate, in zen's unary mode, to a boolean (never an
/// error) for every conforming subject and context.
#[test]
fn generated_accepted_unary_tests_are_total() {
    let values = [
        "5",
        "-1.5",
        "self.stock",
        "len(self.name)",
        "(self.weight ?? 0)",
        "'draft'",
        "'x'",
        "self.name",
        "self.status",
        "true",
        "self.is_taxable",
        "null",
        "[1, 2]",
        "['draft', 'active']",
        "actor.roles",
        "[0..10]",
        "(self.stock..5]",
        "[]",
        "map(self.order_lines, #.quantity)",
    ];
    let parts = [
        "$ > 1",
        "$ == 'draft'",
        "len($) > 0",
        "contains($, 'a')",
        "some($, # > 1)",
        "all($, # != '')",
        "one($, # > 1)",
        "count($, # == 'admin') > 0",
        "$ == null",
        "($ ?? 0) > 1",
        "($ ?? '') == 'x'",
        "not $",
        "$",
        "$ in [1..3]",
        "$ in actor.roles",
        "self.stock > 0",
        "$ + 1 > 2",
        "startsWith(lower($), 'd')",
    ];
    let prefixes = ["", "> ", "< ", ">= ", "<= ", "== ", "!= ", "in ", "not in "];
    let mut singles: Vec<String> = Vec::new();
    for value in values {
        for prefix in prefixes {
            singles.push(format!("{prefix}{value}"));
        }
    }
    singles.extend(parts.iter().map(|p| (*p).to_owned()));
    let mut candidates = singles.clone();
    let joinable = [
        "> 1",
        "< 10",
        "'draft'",
        "[1..5]",
        "null",
        "$ > 1",
        "len($) > 0",
        "some($, # > 1)",
        "true",
        "$ == null",
    ];
    for a in joinable {
        for b in joinable {
            for join in [", ", " and ", " or "] {
                candidates.push(format!("{a}{join}{b}"));
            }
        }
    }
    let env = env_for(SKU);
    let contexts = contexts();
    let limits = ResourceLimitProfile::norn_limits_v1();
    let (mut accepted, mut rejected) = (0_usize, 0_usize);
    let mut admitted = std::collections::BTreeSet::new();
    for (subject_type, subject_values) in subjects() {
        for subject in &subject_values {
            assert!(
                within_slice_limits(subject),
                "subject is not a conforming slice"
            );
        }
        for source in &candidates {
            let test = UnaryTest::compile(source).unwrap_or_else(|err| panic!("{source}: {err}"));
            let Ok(bound) = check_unary_with(&test, &env, &subject_type, &limits) else {
                rejected += 1;
                continue;
            };
            accepted += 1;
            admitted.insert(format!("{subject_type}: {source}"));
            let small = contexts.len().min(3);
            for (index, context) in contexts.iter().enumerate() {
                let subjects = if index < small {
                    &subject_values[..]
                } else {
                    &subject_values[..1]
                };
                for subject in subjects {
                    if let Err(err) =
                        test.evaluate(context, subject, EvaluationBudget::new(bound.units()))
                    {
                        panic!(
                            "accepted `{source}` against `{subject_type}` (estimate {bound}) failed: {err}"
                        );
                    }
                }
            }
        }
    }
    let missing = [
        "number: > self.stock",
        "number: [0..10]",
        "number: > 1, < 10",
        "text: 'draft'",
        "text: in actor.roles",
        "bool: true",
        "number?: null",
        "number?: ($ ?? 0) > 1",
        "list<number>: len($) > 0",
        "list<text>: len($) > 0",
    ]
    .into_iter()
    .filter(|sample| !admitted.contains(*sample))
    .collect::<Vec<_>>();
    assert_eq!(missing.len(), 0, "not admitted: {missing:?}");
    assert!(accepted > 200, "only {accepted} accepted");
    assert!(rejected > 1_000, "only {rejected} rejected");
}

#[test]
fn val_exact_typed_sites_bind_admission_and_execution() {
    let env =
        ZenTypeEnv::input_only(fields([("amount", decimal(3))]), EnvOptions::default()).unwrap();
    let context = Value::object([(
        "input",
        Value::object([("amount", Value::Number("1.005".parse().unwrap()))]),
    )]);
    let run = |source: &str, expected: &Type| {
        Expression::compile(source).unwrap().evaluate_typed_metered(
            &context,
            EvaluationBudget::default(),
            &env,
            expected,
        )
    };
    assert_eq!(
        run("input.amount * 0.1 > 0", &Type::Bool)
            .result
            .unwrap()
            .into_value(),
        Value::Bool(true)
    );
    let refused = run("input.amount / 3 > 0", &Type::Bool);
    assert!(refused.result.is_err());
    assert_eq!(refused.units_used, 0, "refuse before VM execution");
    assert!(
        Expression::compile("input.amount / 3 > 0")
            .unwrap()
            .check_typed(&env, &Type::Bool)
            .unwrap_err()
            .iter()
            .any(|d| d.code == "core.values.inexact")
    );
    assert!(
        run("round(input.amount, 2) > 0", &Type::Bool)
            .result
            .is_err()
    );
    let destination = Type::Decimal {
        scale: 2,
        unit: None,
        rounding: norn_ir::Rounding::HalfAwayFromZero,
        currency_source: None,
        per_unit: None,
    };
    assert_eq!(
        run("input.amount", &destination)
            .result
            .unwrap()
            .into_value(),
        Value::Number("1.01".parse().unwrap())
    );
    assert_eq!(
        run("null", &decimal(2).optional())
            .result
            .unwrap()
            .into_value(),
        Value::Null
    );
    assert!(run("null", &decimal(2)).result.is_err());
    for source in ["{amount: 1 / 3}", "{amount: 1.0005}"] {
        let expected = env.variables().get("input").unwrap();
        Expression::compile(source)
            .unwrap()
            .check_typed(&env, expected)
            .unwrap();
        let attempt = run(source, expected);
        assert!(attempt.result.is_err());
        assert!(
            attempt.units_used > 0,
            "declared Refuse is enforced at the result site"
        );
    }
    let plain =
        ZenTypeEnv::input_only(fields([("amount", Type::Number)]), EnvOptions::default()).unwrap();
    let expression = Expression::compile("input.amount / 3 > 0").unwrap();
    assert!(
        !check_expression_with(
            &expression,
            &plain,
            &Type::Bool,
            &ResourceLimitProfile::norn_limits_v1()
        )
        .unwrap()
        .uses_exact_arithmetic()
    );
    assert!(
        expression
            .evaluate_typed_metered(&context, EvaluationBudget::default(), &plain, &Type::Bool)
            .result
            .is_ok()
    );
}

#[test]
fn val_exact_declared_division_refuses_zero_instead_of_producing_null() {
    let env = ZenTypeEnv::input_only(
        fields([("a", decimal(2)), ("b", decimal(2))]),
        EnvOptions::default(),
    )
    .unwrap();
    let expression = Expression::compile("input.a / input.b").unwrap();
    assert!(expression.check_typed(&env, &decimal(2)).is_ok());
    for (denominator, success) in [("2", true), ("3", false), ("0", false)] {
        let context = Value::object([(
            "input",
            Value::object([
                ("a", Value::Number("1".parse().unwrap())),
                ("b", Value::Number(denominator.parse().unwrap())),
            ]),
        )]);
        assert_eq!(
            expression
                .evaluate_typed_metered(&context, EvaluationBudget::default(), &env, &decimal(2))
                .result
                .is_ok(),
            success
        );
    }
}

#[test]
fn val_round_explicit_site_scopes_division_and_rescale() {
    let env = ZenTypeEnv::input_only(fields([("x", Type::Number)]), EnvOptions::default()).unwrap();
    let run = |source: &str, expected: &Type| {
        Expression::compile(source)
            .unwrap()
            .evaluate_typed_metered(&Value::Null, EvaluationBudget::default(), &env, expected)
            .result
            .map(|e| e.into_value())
    };
    for (mode, expected) in [
        ("half_even", "1"),
        ("half_away_from_zero", "1.01"),
        ("toward_zero", "1"),
    ] {
        assert_eq!(
            run(&format!("round(1.005, 2, '{mode}')"), &Type::Number).unwrap(),
            Value::Number(expected.parse().unwrap())
        );
    }
    assert_eq!(
        run("round(1 / 3, 2, 'half_even') == 0.33", &Type::Bool).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        run(
            "round(round(1 / 3, 3, 'half_even'), 2, 'toward_zero') == 0.33",
            &Type::Bool
        )
        .unwrap(),
        Value::Bool(true)
    );
    for source in [
        "round(1 / 3, 2, 'refuse')",
        "round(1 / 0, 2, 'half_even')",
        "round(1 / 3, 2, 'half_even') + 1 / 3",
        "round((1 / 3) * 3, 2, 'half_even')",
    ] {
        assert!(run(source, &Type::Number).is_err(), "{source}");
    }
    let destination = Type::Decimal {
        scale: 2,
        unit: None,
        rounding: norn_ir::Rounding::HalfAwayFromZero,
        currency_source: None,
        per_unit: None,
    };
    assert_eq!(
        run("round(1.005, 2)", &destination).unwrap(),
        Value::Number("1.01".parse().unwrap())
    );
    let oversized = Expression::compile("round(1, 19)").unwrap();
    assert!(oversized.check_typed(&env, &destination).is_err());
    assert!(oversized.check_typed(&env, &Type::Number).is_ok());
    // Legacy two-argument round stays on the existing function and retains its fuel.
    let old = Expression::compile("round(1.005, 2)")
        .unwrap()
        .evaluate_metered(&Value::Null, EvaluationBudget::default());
    assert_eq!(old.units_used, 6, "preserve legacy round fuel");
    assert_eq!(
        old.result.unwrap().into_value(),
        Value::Number("1.01".parse().unwrap())
    );
    for source in ["round(1, 2, 'unknown')", "round(1, 19, 'half_even')"] {
        assert!(Expression::compile(source).is_err());
    }
}

#[test]
fn val_round_dynamic_divisor_is_nonnullable_at_an_explicit_site() {
    let env = ZenTypeEnv::input_only(
        fields([("a", decimal(2)), ("b", decimal(2))]),
        EnvOptions::default(),
    )
    .unwrap();
    let expression = Expression::compile("round(input.a / input.b, 2, 'half_even')").unwrap();
    let checked = expression.check_typed(&env, &Type::Number).unwrap();
    for (b, success) in [("3", true), ("0", false)] {
        let context = Value::object([(
            "input",
            Value::object([
                ("a", Value::Number("1".parse().unwrap())),
                ("b", Value::Number(b.parse().unwrap())),
            ]),
        )]);
        let attempt = expression.evaluate_typed_metered(
            &context,
            EvaluationBudget::default(),
            &env,
            &Type::Number,
        );
        assert_eq!(attempt.result.is_ok(), success);
        assert!(attempt.units_used <= checked.cost().units());
    }
}

fn rate_environment(currency: &str, denominator: &str) -> (ZenTypeEnv, Type) {
    let unit = |code: &str| norn_ir::UnitRef {
        system: norn_ir::UnitSystem::Ucum,
        code: code.into(),
    };
    let decimal = |unit, currency_source, per_unit| Type::Decimal {
        scale: 3,
        unit,
        currency_source,
        per_unit,
        rounding: norn_ir::Rounding::Refuse,
    };
    let currency_source = Some(norn_ir::metric::DimensionPath {
        links: Vec::new(),
        property: norn_ir::PropertyId("currency".into()),
    });
    let fields = std::collections::BTreeMap::from([
        ("currency".into(), Type::enumeration([currency])),
        (
            "rate".into(),
            decimal(None, currency_source.clone(), Some(unit(denominator))),
        ),
        ("grams".into(), decimal(Some(unit("g")), None, None)),
        ("scalar".into(), Type::Number),
    ]);
    let env = ZenTypeEnv::input_only(fields, norn_expr::EnvOptions::default())
        .expect("fixed currency rate environment");
    let money = Type::Decimal {
        scale: 2,
        unit: None,
        currency_source,
        per_unit: None,
        rounding: norn_ir::Rounding::Refuse,
    };
    (env, money)
}

#[test]
fn val_round_conditional_at_a_decimal_destination_rounds_each_branch() {
    let money = Type::Decimal {
        scale: 2,
        unit: None,
        currency_source: None,
        per_unit: None,
        rounding: norn_ir::Rounding::Refuse,
    };
    let fields = std::collections::BTreeMap::from([
        ("flag".into(), Type::Bool),
        ("low".into(), money.clone()),
        ("high".into(), money.clone()),
    ]);
    let env = ZenTypeEnv::input_only(fields, norn_expr::EnvOptions::default()).unwrap();
    let source = Expression::compile("input.flag ? input.low : input.high").unwrap();
    let checked = source.check_typed(&env, &money).expect("conditional site");
    assert_eq!(
        checked.runtime_source(),
        "input.flag ? round((input.low), 2, 'refuse') : round((input.high), 2, 'refuse')"
    );
}

#[test]
fn val_rate_usd_per_gram_times_grams_uses_destination_and_literal_unit_note() {
    let (env, money) = rate_environment("USD", "g");
    let source = Expression::compile("input.rate * input.grams").unwrap();
    let checked = source
        .check_typed(&env, &money)
        .expect("bounded rate product");
    assert!(checked.uses_exact_arithmetic());
    assert!(checked.runtime_source().contains("round(("));
    let context = Value::object([(
        "input",
        Value::object([
            ("currency", Value::String("USD".into())),
            ("rate", Value::Number("15".parse().unwrap())),
            ("grams", Value::Number("20".parse().unwrap())),
            ("scalar", Value::Number("2".parse().unwrap())),
        ]),
    )]);
    let result = source
        .evaluate_typed_metered(
            &context,
            norn_expr::EvaluationBudget::default(),
            &env,
            &money,
        )
        .result
        .unwrap();
    assert_eq!(
        result.value(),
        &norn_expr::Value::Number("300".parse().unwrap())
    );
    let checked = Expression::compile("input.grams > 0")
        .unwrap()
        .check_typed(&env, &Type::Bool)
        .unwrap();
    assert!(
        checked
            .notes()
            .iter()
            .any(|note| note.code == "core.values.literal_unit" && note.message.contains('g'))
    );
}

#[test]
fn val_rate_refuses_mismatched_units_compounds_erased_scalars_and_wrong_destinations() {
    let (env, money) = rate_environment("USD", "mg");
    assert!(
        Expression::compile("input.rate * input.grams")
            .unwrap()
            .check_typed(&env, &money)
            .is_err()
    );
    let (env, money) = rate_environment("USD", "g");
    for source in [
        "input.rate * input.rate",
        "input.grams + input.scalar",
        "input.scalar * input.grams",
    ] {
        assert!(
            Expression::compile(source)
                .unwrap()
                .check_typed(&env, &money)
                .is_err(),
            "{source}"
        );
    }
    assert!(
        Expression::compile("input.rate * input.grams")
            .unwrap()
            .check_typed(&env, &Type::Number)
            .is_err()
    );
}

#[test]
fn val_exact_admitted_legacy_inputs_keep_generated_presence_and_actual_fuel() {
    let env = ZenTypeEnv::input_only(
        fields([("name", Type::text().optional())]),
        EnvOptions::default(),
    )
    .unwrap();
    let context = Value::object([(
        "input",
        Value::object([("name", Value::String("a".repeat(30_000)))]),
    )]);
    let expression = Expression::compile("len(lower(upper(input.name))) > 0").unwrap();
    assert!(expression.check_typed(&env, &Type::Bool).is_err());
    let attempt = expression.evaluate_admitted_metered(
        &context,
        EvaluationBudget::default(),
        &env,
        &Type::Bool,
    );
    assert_eq!(attempt.result.unwrap().into_value(), Value::Bool(true));
    assert!(attempt.units_used > 0);
    let (env, money) = rate_environment("USD", "g");
    let invalid = Expression::compile("input.scalar * input.grams").unwrap();
    assert!(
        invalid
            .evaluate_admitted_metered(&Value::Null, EvaluationBudget::default(), &env, &money)
            .result
            .is_err()
    );
}

#[test]
fn val_rate_dynamic_currency_is_outside_the_bounded_exact_profile() {
    let source = Some(norn_ir::metric::DimensionPath {
        links: Vec::new(),
        property: norn_ir::PropertyId("currency".into()),
    });
    let env = ZenTypeEnv::input_only(
        fields([
            ("currency", Type::enumeration(["USD", "EUR"])),
            (
                "amount",
                Type::Decimal {
                    scale: 2,
                    unit: None,
                    currency_source: source,
                    per_unit: None,
                    rounding: norn_ir::Rounding::Refuse,
                },
            ),
        ]),
        EnvOptions::default(),
    )
    .unwrap();
    let expression = Expression::compile("input.amount == input.amount").unwrap();
    assert!(expression.check_typed(&env, &Type::Bool).is_err());
    check_expression_with(&expression, &env, &Type::Bool, &roomy_limits())
        .expect("legacy profile remains available");
}

#[test]
fn a_prepared_admission_runs_only_the_expression_that_prepared_it() {
    let env = ZenTypeEnv::input_only(fields([("n", Type::Number)]), EnvOptions::default()).unwrap();
    let context = Value::object([("input", Value::object([("n", Value::from(3_i64))]))]);
    let positive = Expression::compile("input.n > 0").unwrap();
    let prepared = positive.prepare_admitted(&env, &Type::Bool);
    let attempt = positive.evaluate_prepared(
        &prepared,
        &context,
        EvaluationBudget::default(),
        &env,
        &Type::Bool,
    );
    assert_eq!(attempt.result.unwrap().into_value(), Value::Bool(true));
    let negative = Expression::compile("input.n < 0").unwrap();
    let refused = negative.evaluate_prepared(
        &prepared,
        &context,
        EvaluationBudget::default(),
        &env,
        &Type::Bool,
    );
    assert!(
        matches!(&refused.result, Err(norn_expr::ExprError::Compile { message }) if message.contains("input.n > 0")),
        "{:?}",
        refused.result
    );
    assert_eq!(refused.units_used, 0);
}

#[test]
fn val_exact_admits_and_evaluates_temporal_and_string_builtins_with_decimals()
-> Result<(), Box<dyn std::error::Error>> {
    let shift_def: ObjectTypeDef = serde_json::from_value(serde_json::json!({
        "name": "time.Shift",
        "properties": [
            {"id": "count", "type": {"kind": "integer"}},
            {"id": "hours", "type": {"kind": "decimal", "scale": 2}},
            {"id": "start_date", "type": {"kind": "date"}},
            {"id": "end_date", "type": {"kind": "date"}},
            {"id": "start_ts", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "end_ts", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "other_start_ts", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "other_end_ts", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "local_wall", "type": {"kind": "text"}},
            {"id": "code", "type": {"kind": "text"}}
        ]
    }))?;
    let object_types = [shift_def];
    let defs = norn_expr::EntityDefinitions {
        property_types: &[],
        interfaces: &[],
        object_types: &object_types,
        extensions: &[],
    };
    let env = ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default())
        .map_err(|errors| format!("env: {errors:?}"))?
        .bind_self(&name("time.Shift"))
        .map_err(|error| format!("bind_self: {error:?}"))?;

    let make_context = |count: i64,
                        hours: &str,
                        start_date: &str,
                        end_date: &str|
     -> Result<Value, Box<dyn std::error::Error>> {
        Ok(Value::object([(
            "self",
            Value::object([
                ("count", Value::from(count)),
                ("hours", Value::Number(hours.parse::<Number>()?)),
                ("start_date", Value::from(start_date)),
                ("end_date", Value::from(end_date)),
                ("start_ts", Value::from("2026-03-09T14:00:00Z")),
                ("end_ts", Value::from("2026-03-09T18:00:00Z")),
                ("other_start_ts", Value::from("2026-03-09T16:30:00Z")),
                ("other_end_ts", Value::from("2026-03-09T20:00:00Z")),
                ("local_wall", Value::from("2025-11-02T01:30:00")),
                ("code", Value::from("  Shift-Alpha-01  ")),
            ]),
        )]))
    };

    let reproducer = "((self.count >= 0) and ((self.hours >= 0.00) and (self.hours <= 24.00))) and (date(self.start_date) < date(self.end_date))";
    let expr = Expression::compile(reproducer)?;
    let checked = expr
        .check_typed(&env, &Type::Bool)
        .map_err(|errors| format!("reproducer check_typed failed: {errors:?}"))?;
    assert!(checked.uses_exact_arithmetic());
    expr.check_admitted(&env, &Type::Bool)
        .map_err(|errors| format!("reproducer check_admitted failed: {errors:?}"))?;
    let prepared = expr.prepare_admitted(&env, &Type::Bool);

    for (count, hours, start_date, end_date, expected_bool) in [
        (1, "8.50", "2026-01-01", "2026-01-02", true),
        (0, "0.00", "2026-01-01", "2026-12-31", true),
        (1, "24.00", "2026-01-02", "2026-01-02", false),
        (1, "8.50", "2026-01-05", "2026-01-02", false),
        (1, "24.01", "2026-01-01", "2026-01-02", false),
        (-1, "8.50", "2026-01-01", "2026-01-02", false),
    ] {
        let context = make_context(count, hours, start_date, end_date)?;
        let typed_val = expr
            .evaluate_typed_metered(&context, EvaluationBudget::default(), &env, &Type::Bool)
            .result?
            .into_value();
        let admitted_val = expr
            .evaluate_admitted_metered(&context, EvaluationBudget::default(), &env, &Type::Bool)
            .result?
            .into_value();
        let prepared_val = expr
            .evaluate_prepared(
                &prepared,
                &context,
                EvaluationBudget::default(),
                &env,
                &Type::Bool,
            )
            .result?
            .into_value();
        assert_eq!(typed_val, Value::Bool(expected_bool));
        assert_eq!(admitted_val, Value::Bool(expected_bool));
        assert_eq!(prepared_val, Value::Bool(expected_bool));
    }

    // Invalid dynamic date text still fails closed as a typed evaluation error.
    let bad_date_ctx = make_context(1, "8.50", "2026-02-30", "2026-03-01")?;
    let bad_attempt = expr.evaluate_prepared(
        &prepared,
        &bad_date_ctx,
        EvaluationBudget::default(),
        &env,
        &Type::Bool,
    );
    assert!(matches!(
        bad_attempt.result,
        Err(norn_expr::ExprError::Evaluation { .. })
    ));

    // All exact temporal and pure string builtins combined with Decimal comparisons.
    let valid_ctx = make_context(2, "8.50", "2026-01-01", "2026-01-05")?;
    for (source, expected_val) in [
        (
            "(self.hours > 0.00) and (timestamp(self.start_ts) < timestamp(self.end_ts))",
            true,
        ),
        (
            "(self.hours > 0.00) and (days_between(date(self.start_date), date(self.end_date)) == 4)",
            true,
        ),
        (
            "(self.hours > 0.00) and (add_days(date(self.start_date), self.count) == date('2026-01-03'))",
            true,
        ),
        (
            "(self.hours * 3600 > 0) and (seconds_between(timestamp(self.start_ts), timestamp(self.end_ts)) == 14400)",
            true,
        ),
        (
            "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), 14400) == timestamp(self.end_ts))",
            true,
        ),
        (
            "(self.hours > 0.00) and intervals_overlap(timestamp(self.start_ts), timestamp(self.end_ts), timestamp(self.other_start_ts), timestamp(self.other_end_ts))",
            true,
        ),
        (
            "(self.hours > 0.00) and (interval_gap_seconds(timestamp(self.start_ts), timestamp(self.end_ts), timestamp(self.other_start_ts), timestamp(self.other_end_ts)) == 0)",
            true,
        ),
        (
            "(self.hours > 0.00) and (interval_intersection_seconds(timestamp(self.start_ts), timestamp(self.end_ts), timestamp(self.other_start_ts), timestamp(self.other_end_ts)) == 5400)",
            true,
        ),
        (
            "(self.hours > 0.00) and (resolve_local_timestamp(self.local_wall, 'America/New_York', 'earlier') < resolve_local_timestamp(self.local_wall, 'America/New_York', 'later'))",
            true,
        ),
        (
            "(self.hours > 0.00) and startsWith(self.code, '  Shift-')",
            true,
        ),
        ("(self.hours > 0.00) and endsWith(self.code, '-01  ')", true),
        ("(self.hours > 0.00) and contains(self.code, 'Alpha')", true),
        (
            "(self.hours > 0.00) and (trim(self.code) == 'Shift-Alpha-01')",
            true,
        ),
        (
            "(self.hours > 0.00) and (lower(self.code) == '  shift-alpha-01  ')",
            true,
        ),
        (
            "(self.hours > 0.00) and (upper(take(self.code, 7)) == '  SHIFT')",
            true,
        ),
        (
            "(self.hours > 0.00) and (join(tokens(self.code, 'alnum', 4, 8), '/') == 'Shift/Alpha/01')",
            true,
        ),
        (
            "(self.hours > 0.00) and (len(split(self.code, '')) - 2 == 18)",
            true,
        ),
        (
            "(self.hours > 0.00) and (round(seconds_between(timestamp(self.start_ts), timestamp(self.other_start_ts)) / 3600, 2, 'half_even') == 2.50)",
            true,
        ),
    ] {
        let compiled = Expression::compile(source)?;
        let checked = compiled
            .check_typed(&env, &Type::Bool)
            .map_err(|errors| format!("`{source}` check_typed failed: {errors:?}"))?;
        assert!(checked.uses_exact_arithmetic(), "{source}");
        let eval_val = compiled
            .evaluate_admitted_metered(&valid_ctx, EvaluationBudget::default(), &env, &Type::Bool)
            .result?
            .into_value();
        assert_eq!(eval_val, Value::Bool(expected_val), "{source}");
    }

    // Temporal numeric result divided into an explicit Decimal destination.
    let hours_dest = Type::Decimal {
        scale: 2,
        unit: None,
        rounding: norn_ir::Rounding::HalfEven,
        currency_source: None,
        per_unit: None,
    };
    let div_expr = Expression::compile(
        "seconds_between(timestamp(self.start_ts), timestamp(self.other_start_ts)) / 3600",
    )?;
    div_expr
        .check_typed(&env, &hours_dest)
        .map_err(|errors| format!("decimal destination temporal division failed: {errors:?}"))?;
    let div_val = div_expr
        .evaluate_typed_metered(&valid_ctx, EvaluationBudget::default(), &env, &hours_dest)
        .result?
        .into_value();
    assert_eq!(div_val, Value::Number("2.5".parse::<Number>()?));

    // Negative controls: inexact / unsupported numeric functions, bare division,
    // membership, and over-scale literals STILL fail closed with `core.values.inexact`.
    for refused_source in [
        "abs(self.hours) >= 0.00",
        "floor(self.hours) >= 0",
        "ceil(self.hours) >= 0",
        "trunc(self.hours, 1) >= 0",
        "round(self.hours, 1) >= 0",
        "round(self.hours) >= 0",
        "self.hours / 2 >= 0",
        "(self.hours >= 0.00) and (seconds_between(timestamp(self.start_ts), timestamp(self.end_ts)) / 3600 >= 1)",
        "round(days_between(date(self.start_date), add_days(date(self.start_date), 1 / 3)), 2, 'half_even') >= 0",
        "self.hours in [0.00, 8.50]",
        "self.hours not in [0.00, 8.50]",
        "self.hours >= 0.0000000000000000001",
        "sum([self.hours]) >= 0",
    ] {
        let compiled = Expression::compile(refused_source)?;
        let Err(errors) = compiled.check_typed(&env, &Type::Bool) else {
            return Err(format!("`{refused_source}` must refuse with core.values.inexact").into());
        };
        assert!(
            errors.iter().any(|d| d.code == "core.values.inexact"),
            "`{refused_source}` expected core.values.inexact, got {errors:?}"
        );
    }

    // Over-scale explicit round (> 18) refuses at compile time for 3-arg round and
    // with `core.values.inexact` for 2-arg round inside a Decimal destination.
    assert!(Expression::compile("round(self.hours, 19, 'half_even') >= 0").is_err());
    let oversized_round = Expression::compile("round(self.hours, 19)")?;
    let Err(oversized_errors) = oversized_round.check_typed(&env, &hours_dest) else {
        return Err("round(self.hours, 19) at Decimal destination must refuse".into());
    };
    assert!(
        oversized_errors
            .iter()
            .any(|d| d.code == "core.values.inexact"),
        "expected core.values.inexact for round scale > 18, got {oversized_errors:?}"
    );

    // `avg` stays refused outside the profile.
    let avg_expr = Expression::compile("avg([self.hours]) >= 0")?;
    assert!(avg_expr.check_typed(&env, &Type::Bool).is_err());

    // Runtime exact-VM negative controls: array `contains` and numeric functions remain refused.
    for vm_refused in [
        "contains([1, 2], 1)",
        "abs(1.5)",
        "floor(1.5)",
        "ceil(1.5)",
        "sum([1.5])",
    ] {
        let attempt = Expression::compile(vm_refused)?.evaluate_exact_metered(
            &Value::Null,
            EvaluationBudget::default(),
            None,
        );
        assert!(
            attempt.result.is_err(),
            "exact VM must refuse `{vm_refused}` at runtime"
        );
    }

    Ok(())
}

#[test]
fn val_exact_ternary_arms_nanoseconds_and_temporal_amounts()
-> Result<(), Box<dyn std::error::Error>> {
    let shift_def: ObjectTypeDef = serde_json::from_value(serde_json::json!({
        "name": "time.PrecisionShift",
        "properties": [
            {"id": "flag", "type": {"kind": "boolean"}},
            {"id": "other_flag", "type": {"kind": "boolean"}},
            {"id": "count", "type": {"kind": "integer"}},
            {"id": "hours", "type": {"kind": "decimal", "scale": 2}},
            {"id": "start_date", "type": {"kind": "date"}},
            {"id": "start_ts", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "one_sec_ts", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "nano_start", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "nano_end", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "nano_other_start", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "nano_other_end", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "nano_gap_start", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "nano_gap_end", "type": {"kind": "timestamp", "timezone": "utc"}}
        ]
    }))?;
    let object_types = [shift_def];
    let defs = norn_expr::EntityDefinitions {
        property_types: &[],
        interfaces: &[],
        object_types: &object_types,
        extensions: &[],
    };
    let env = ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default())
        .map_err(|errors| format!("env: {errors:?}"))?
        .bind_self(&name("time.PrecisionShift"))
        .map_err(|error| format!("bind_self: {error:?}"))?;

    let make_ctx =
        |flag: bool, other_flag: bool, hours: &str| -> Result<Value, Box<dyn std::error::Error>> {
            Ok(Value::object([(
                "self",
                Value::object([
                    ("flag", Value::Bool(flag)),
                    ("other_flag", Value::Bool(other_flag)),
                    ("count", Value::from(1_i64)),
                    ("hours", Value::Number(hours.parse::<Number>()?)),
                    ("start_date", Value::from("2026-01-01")),
                    ("start_ts", Value::from("2026-03-09T14:00:00Z")),
                    ("one_sec_ts", Value::from("2026-03-09T14:00:01Z")),
                    ("nano_start", Value::from("2026-03-09T14:00:00.000000125Z")),
                    ("nano_end", Value::from("2026-03-09T14:00:01.000000625Z")),
                    (
                        "nano_other_start",
                        Value::from("2026-03-09T14:00:00.500000125Z"),
                    ),
                    (
                        "nano_other_end",
                        Value::from("2026-03-09T14:00:02.000000625Z"),
                    ),
                    (
                        "nano_gap_start",
                        Value::from("2026-03-09T14:00:01.250000625Z"),
                    ),
                    (
                        "nano_gap_end",
                        Value::from("2026-03-09T14:00:02.250000625Z"),
                    ),
                ]),
            )]))
        };

    // 1. Ternary division in true arm, false arm, and nested ternary under explicit round(...).
    let true_arm = Expression::compile(
        "round(self.flag ? seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3 : 0, 2, 'half_even')",
    )?;
    true_arm
        .check_typed(&env, &Type::Number)
        .map_err(|errors| format!("true_arm check_typed: {errors:?}"))?;
    assert_eq!(
        true_arm
            .evaluate_typed_metered(
                &make_ctx(true, false, "8.50")?,
                EvaluationBudget::default(),
                &env,
                &Type::Number,
            )
            .result?
            .into_value(),
        Value::Number("0.33".parse::<Number>()?)
    );
    assert_eq!(
        true_arm
            .evaluate_typed_metered(
                &make_ctx(false, false, "8.50")?,
                EvaluationBudget::default(),
                &env,
                &Type::Number,
            )
            .result?
            .into_value(),
        Value::Number("0".parse::<Number>()?)
    );

    let false_arm = Expression::compile(
        "round(self.flag ? 0 : seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3, 2, 'half_even')",
    )?;
    false_arm
        .check_typed(&env, &Type::Number)
        .map_err(|errors| format!("false_arm check_typed: {errors:?}"))?;
    assert_eq!(
        false_arm
            .evaluate_typed_metered(
                &make_ctx(false, false, "8.50")?,
                EvaluationBudget::default(),
                &env,
                &Type::Number,
            )
            .result?
            .into_value(),
        Value::Number("0.33".parse::<Number>()?)
    );
    assert_eq!(
        false_arm
            .evaluate_typed_metered(
                &make_ctx(true, false, "8.50")?,
                EvaluationBudget::default(),
                &env,
                &Type::Number,
            )
            .result?
            .into_value(),
        Value::Number("0".parse::<Number>()?)
    );

    let nested = Expression::compile(
        "round(self.flag ? (self.other_flag ? seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3 : 2 / 3) : 5 / 3, 2, 'half_even')",
    )?;
    nested
        .check_typed(&env, &Type::Number)
        .map_err(|errors| format!("nested check_typed: {errors:?}"))?;
    for (flag, other_flag, expected_num) in [
        (true, true, "0.33"),
        (true, false, "0.67"),
        (false, true, "1.67"),
    ] {
        assert_eq!(
            nested
                .evaluate_typed_metered(
                    &make_ctx(flag, other_flag, "8.50")?,
                    EvaluationBudget::default(),
                    &env,
                    &Type::Number,
                )
                .result?
                .into_value(),
            Value::Number(expected_num.parse::<Number>()?)
        );
    }

    // Ternary division under a declared Decimal destination (both arms).
    let half_even_dest = Type::Decimal {
        scale: 2,
        unit: None,
        rounding: norn_ir::Rounding::HalfEven,
        currency_source: None,
        per_unit: None,
    };
    let dest_ternary = Expression::compile(
        "self.flag ? seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3 : 2 / 3",
    )?;
    dest_ternary
        .check_typed(&env, &half_even_dest)
        .map_err(|errors| format!("dest_ternary check_typed: {errors:?}"))?;
    assert_eq!(
        dest_ternary
            .evaluate_typed_metered(
                &make_ctx(true, false, "8.50")?,
                EvaluationBudget::default(),
                &env,
                &half_even_dest,
            )
            .result?
            .into_value(),
        Value::Number("0.33".parse::<Number>()?)
    );
    assert_eq!(
        dest_ternary
            .evaluate_typed_metered(
                &make_ctx(false, false, "8.50")?,
                EvaluationBudget::default(),
                &env,
                &half_even_dest,
            )
            .result?
            .into_value(),
        Value::Number("0.67".parse::<Number>()?)
    );

    // Negative controls: bare division in ternary condition MUST refuse statically AND at runtime.
    let ctx_true = make_ctx(true, false, "8.50")?;
    for bad_cond in [
        "round((1 / 3 > 0) ? 1 : 2, 2, 'half_even')",
        "round((seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3 > 0) ? 1 : 2, 2, 'half_even')",
        "round((0.0000000000000000001 > 0) ? 1 : 2, 2, 'half_even')",
    ] {
        let compiled = Expression::compile(bad_cond)?;
        let Err(errors) = compiled.check_typed(&env, &Type::Number) else {
            return Err(format!("`{bad_cond}` must refuse with core.values.inexact").into());
        };
        assert!(
            errors.iter().any(|d| d.code == "core.values.inexact"),
            "`{bad_cond}` expected core.values.inexact, got {errors:?}"
        );
        assert!(
            compiled
                .evaluate_exact_metered(&ctx_true, EvaluationBudget::default(), None)
                .result
                .is_err(),
            "exact VM must refuse `{bad_cond}` at runtime too"
        );
    }

    // Non-final division inside the true arm still refuses at runtime.
    let non_final_true_arm =
        Expression::compile("round(self.flag ? (1 / 3) * 3 : 0, 2, 'half_even')")?;
    assert!(
        non_final_true_arm
            .evaluate_typed_metered(&ctx_true, EvaluationBudget::default(), &env, &Type::Number)
            .result
            .is_err()
    );

    // 2. Nanosecond duration arithmetic & comparison against Decimal and integer operands
    // inside the exact VM (`self.hours` activates exact arithmetic on every case).
    for source in [
        "(self.hours > 0.00) and (seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)) == 1.0000005) and (seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)) > self.count)",
        "seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)) + self.hours == 9.5000005",
        "(self.hours > 0.00) and (seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)) * 2 == 2.000001)",
        "(self.hours > 0.00) and (interval_intersection_seconds(timestamp(self.nano_start), timestamp(self.nano_end), timestamp(self.nano_other_start), timestamp(self.nano_other_end)) == 0.5000005) and (interval_intersection_seconds(timestamp(self.nano_start), timestamp(self.nano_end), timestamp(self.nano_other_start), timestamp(self.nano_other_end)) < self.count)",
        "(interval_gap_seconds(timestamp(self.nano_start), timestamp(self.nano_end), timestamp(self.nano_gap_start), timestamp(self.nano_gap_end)) == 0.25) and (interval_gap_seconds(timestamp(self.nano_start), timestamp(self.nano_end), timestamp(self.nano_gap_start), timestamp(self.nano_gap_end)) + self.hours == 8.75)",
    ] {
        let compiled = Expression::compile(source)?;
        let checked = compiled
            .check_typed(&env, &Type::Bool)
            .map_err(|errors| format!("nanosecond `{source}` check_typed: {errors:?}"))?;
        assert!(checked.uses_exact_arithmetic(), "{source}");
        let val = compiled
            .evaluate_admitted_metered(&ctx_true, EvaluationBudget::default(), &env, &Type::Bool)
            .result?
            .into_value();
        assert_eq!(val, Value::Bool(true), "{source}");
    }

    // 3. Fractional `add_days` and `add_seconds` refuse statically (literals) and at runtime (dynamic decimals/sub-second durations).
    for static_frac in [
        "(self.hours > 0.00) and (add_days(date(self.start_date), 1.5) == date('2026-01-02'))",
        "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), 0.25) == timestamp(self.one_sec_ts))",
    ] {
        assert!(
            Expression::compile(static_frac)?
                .check_typed(&env, &Type::Bool)
                .is_err(),
            "static fractional amount must refuse: {static_frac}"
        );
    }

    let frac_ctx = make_ctx(true, false, "1.50")?;
    for runtime_frac in [
        "(self.hours > 0.00) and (add_days(date(self.start_date), self.hours) == date('2026-01-02'))",
        "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), self.hours) == timestamp(self.one_sec_ts))",
        "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), seconds_between(timestamp(self.nano_start), timestamp(self.nano_end))) == timestamp(self.one_sec_ts))",
    ] {
        let compiled = Expression::compile(runtime_frac)?;
        compiled
            .check_typed(&env, &Type::Bool)
            .map_err(|errors| format!("dynamic frac `{runtime_frac}` check_typed: {errors:?}"))?;
        let attempt = compiled.evaluate_admitted_metered(
            &frac_ctx,
            EvaluationBudget::default(),
            &env,
            &Type::Bool,
        );
        assert!(
            matches!(attempt.result, Err(norn_expr::ExprError::Evaluation { .. })),
            "runtime fractional temporal amount must fail closed: `{runtime_frac}`, got {:?}",
            attempt.result
        );
    }

    // 4. Explicit `round(..., 0, 'half_even')` inside temporal amounts succeeds, while bare division refuses statically.
    for rounded_amount in [
        "(self.hours > 0.00) and (add_days(date(self.start_date), round(self.hours / 2, 0, 'half_even')) == date('2026-01-05'))",
        "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), round(seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)), 0, 'half_even')) == timestamp(self.one_sec_ts))",
    ] {
        let compiled = Expression::compile(rounded_amount)?;
        compiled.check_typed(&env, &Type::Bool).map_err(|errors| {
            format!("rounded amount `{rounded_amount}` check_typed: {errors:?}")
        })?;
        let val = compiled
            .evaluate_admitted_metered(&ctx_true, EvaluationBudget::default(), &env, &Type::Bool)
            .result?
            .into_value();
        assert_eq!(val, Value::Bool(true), "{rounded_amount}");
    }

    for bare_div_amount in [
        "(self.hours > 0.00) and (add_days(date(self.start_date), self.hours / 2) == date('2026-01-05'))",
        "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), self.hours / 2) == timestamp(self.one_sec_ts))",
    ] {
        let Err(errors) = Expression::compile(bare_div_amount)?.check_typed(&env, &Type::Bool)
        else {
            return Err(format!("`{bare_div_amount}` must refuse bare division").into());
        };
        assert!(
            errors.iter().any(|d| d.code == "core.values.inexact"),
            "`{bare_div_amount}` expected core.values.inexact, got {errors:?}"
        );
    }

    Ok(())
}

#[test]
fn val_exact_isolates_ternary_conditions_and_call_arguments_from_outer_site()
-> Result<(), Box<dyn std::error::Error>> {
    let shift_def: ObjectTypeDef = serde_json::from_value(serde_json::json!({
        "name": "time.SiteIsolationShift",
        "properties": [
            {"id": "flag", "type": {"kind": "boolean"}},
            {"id": "hours", "type": {"kind": "decimal", "scale": 2}},
            {"id": "start_date", "type": {"kind": "date"}},
            {"id": "end_date", "type": {"kind": "date"}},
            {"id": "start_ts", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "one_sec_ts", "type": {"kind": "timestamp", "timezone": "utc"}}
        ]
    }))?;
    let object_types = [shift_def];
    let defs = norn_expr::EntityDefinitions {
        property_types: &[],
        interfaces: &[],
        object_types: &object_types,
        extensions: &[],
    };
    let env = ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default())
        .map_err(|errors| format!("env: {errors:?}"))?
        .bind_self(&name("time.SiteIsolationShift"))
        .map_err(|error| format!("bind_self: {error:?}"))?;
    let ctx = Value::object([(
        "self",
        Value::object([
            ("flag", Value::Bool(true)),
            ("hours", Value::Number("8.50".parse::<Number>()?)),
            ("start_date", Value::from("2026-01-01")),
            ("end_date", Value::from("2026-01-05")),
            ("start_ts", Value::from("2026-03-09T14:00:00Z")),
            ("one_sec_ts", Value::from("2026-03-09T14:00:01Z")),
        ]),
    )]);

    // Terminating quotients and 2-arg `round` inside ternary conditions or non-`round`
    // call arguments MUST NOT inherit the enclosing `round(..., scale, mode)` site.
    for isolated_refusal in [
        "round((1 / 2 > 0) ? 1 : 2, 2, 'half_even')",
        "round((round(1.25, 1) > 1) ? 1 : 2, 2, 'half_even')",
        "round(((self.flag ? 1 / 2 : 1) > 0) ? 1 : 2, 2, 'half_even')",
        "round(days_between(date(self.start_date), add_days(date(self.start_date), 1 / 2)), 2, 'half_even')",
        "round(days_between(date(self.start_date), add_days(date(self.start_date), round(1.25, 0))), 2, 'half_even')",
    ] {
        let compiled = Expression::compile(isolated_refusal)?;
        let Err(errors) = compiled.check_typed(&env, &Type::Number) else {
            return Err(format!("`{isolated_refusal}` must refuse statically").into());
        };
        assert!(
            errors.iter().any(|d| d.code == "core.values.inexact"),
            "`{isolated_refusal}` expected core.values.inexact, got {errors:?}"
        );
        assert!(
            compiled
                .evaluate_exact_metered(&ctx, EvaluationBudget::default(), None)
                .result
                .is_err(),
            "exact VM must refuse `{isolated_refusal}` directly at runtime"
        );
        assert!(
            compiled
                .evaluate_metered(&ctx, EvaluationBudget::default())
                .result
                .is_err(),
            "metered VM inside explicit round must refuse `{isolated_refusal}` at runtime"
        );
    }

    // Direct top-level Decimal site (`evaluate_exact_metered(..., Some(&site))`) must
    // also isolate ternary conditions and non-`round` call arguments from the top-level site.
    let top_site = norn_ir::PropertyType::Decimal {
        additivity: norn_ir::PropertyAdditivity::Undeclared {},
        scale: norn_ir::WholeNumber(2),
        rounding: Some(norn_ir::Rounding::HalfEven),
        unit: None,
        currency_source: None,
        per_unit: None,
        unit_source: Vec::new(),
    };
    for top_refusal in [
        "(1 / 2 > 0) ? 1 : 2",
        "(round(1.25, 1) > 1) ? 1 : 2",
        "days_between(date(self.start_date), add_days(date(self.start_date), 1 / 2))",
    ] {
        let compiled = Expression::compile(top_refusal)?;
        assert!(
            compiled
                .evaluate_exact_metered(&ctx, EvaluationBudget::default(), Some(&top_site))
                .result
                .is_err(),
            "top-level Decimal site must isolate `{top_refusal}` at runtime"
        );
    }
    assert_eq!(
        Expression::compile("self.flag ? 1 / 3 : 2")?
            .evaluate_exact_metered(&ctx, EvaluationBudget::default(), Some(&top_site))
            .result?
            .into_value(),
        Value::Number("0.33".parse::<Number>()?)
    );

    // Positive controls: explicit inner `round(..., scale, mode)` and exact temporal
    // comparisons inside ternary conditions or non-`round` call arguments still work,
    // and the enclosing rounding site resumes for the ternary value arms.
    for (source, expected_num) in [
        (
            "round((round(1 / 2, 1, 'half_even') > 0) ? 1 / 3 : 2, 2, 'half_even')",
            "0.33",
        ),
        (
            "round((date(self.start_date) < date(self.end_date)) ? seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3 : 2, 2, 'half_even')",
            "0.33",
        ),
        (
            "round(days_between(date(self.start_date), add_days(date(self.start_date), round(1 / 2, 0, 'half_even'))), 2, 'half_even')",
            "0",
        ),
    ] {
        let compiled = Expression::compile(source)?;
        compiled
            .check_typed(&env, &Type::Number)
            .map_err(|errors| format!("`{source}` check_typed: {errors:?}"))?;
        let exact_val = compiled
            .evaluate_exact_metered(&ctx, EvaluationBudget::default(), None)
            .result?
            .into_value();
        assert_eq!(exact_val, Value::Number(expected_num.parse::<Number>()?));
        let typed_val = compiled
            .evaluate_typed_metered(&ctx, EvaluationBudget::default(), &env, &Type::Number)
            .result?
            .into_value();
        assert_eq!(typed_val, Value::Number(expected_num.parse::<Number>()?));
    }

    Ok(())
}

#[test]
fn literal_table_lookup_admits_non_null_string_key_and_refuses_invalid_shapes()
-> Result<(), Box<dyn std::error::Error>> {
    let env = ZenTypeEnv::input_only(
        std::collections::BTreeMap::from([
            ("uom".to_owned(), Type::text()),
            ("maybe_uom".to_owned(), Type::text().optional()),
            ("qty".to_owned(), Type::Integer),
        ]),
        EnvOptions::default(),
    )?;

    // Valid literal-table lookup with fallback yields string and evaluates hit + miss cleanly.
    let lookup =
        Expression::compile("({'Nos': 'each', 'Kg': 'kg', 'Litre': 'l'})[input.uom] ?? input.uom")?;
    check_expression(&lookup, &env, &Type::text())
        .map_err(|errors| format!("lookup failed: {errors:?}"))?;
    for (uom, expected) in [
        ("Nos", "each"),
        ("Kg", "kg"),
        ("Litre", "l"),
        ("PALLET", "PALLET"),
    ] {
        let ctx = Value::object([(
            "input",
            Value::object([
                ("uom", Value::String(uom.to_owned())),
                ("maybe_uom", Value::Null),
                ("qty", Value::Number(Number::from(1))),
            ]),
        )]);
        let result = lookup.evaluate(&ctx, EvaluationBudget::default())?;
        assert_eq!(result.into_value(), Value::String(expected.to_owned()));
    }

    // Dynamic read on an environment record remains refused.
    assert_eq!(
        check(&env, "input[input.uom]", &Type::Json),
        Err(vec![codes::DYNAMIC_READ])
    );
    // Empty table remains refused.
    assert_eq!(
        check(&env, "({})[input.uom]", &Type::Json),
        Err(vec![codes::DYNAMIC_READ])
    );
    // Nullable key refuses with NULLABLE.
    assert_eq!(
        check(
            &env,
            "({'Nos': 'each'})[input.maybe_uom] ?? 'each'",
            &Type::text()
        ),
        Err(vec![codes::NULLABLE])
    );
    // Non-string key refuses with TYPE_ERROR.
    assert_eq!(
        check(&env, "({'1': 'each'})[input.qty] ?? 'each'", &Type::text()),
        Err(vec![codes::TYPE_ERROR])
    );
    // Mixed-type table refuses with TYPE_ERROR.
    assert_eq!(
        check(&env, "({'a': 'each', 'b': 1})[input.uom]", &Type::Json),
        Err(vec![codes::TYPE_ERROR])
    );

    // Condition null-guard narrows optional record links for both Norn and zen's strict cross-check.
    let guarded_env = ZenTypeEnv::input_only_with_records(
        std::collections::BTreeMap::from([(
            "test.Receipt".to_owned(),
            std::collections::BTreeMap::from([("received_qty".to_owned(), decimal(6))]),
        )]),
        std::collections::BTreeMap::from([
            ("inspected_qty".to_owned(), decimal(6)),
            (
                "receipt".to_owned(),
                Type::Record("test.Receipt".to_owned()).optional(),
            ),
        ]),
        EnvOptions::default(),
    )?;
    let cond = Expression::compile("input.receipt != null")?;
    let body = Expression::compile("input.inspected_qty <= input.receipt.received_qty")?;
    norn_expr::check_expression_under(&body, &cond, &guarded_env, &Type::Bool)
        .map_err(|errors| format!("guarded optional-link comparison failed: {errors:?}"))?;
    Ok(())
}

#[test]
fn inherited_expression_permits_narrowed_null_checks_without_weakening_strict_mode()
-> Result<(), Box<dyn std::error::Error>> {
    let env = ZenTypeEnv::input_only_with_records(
        std::collections::BTreeMap::from([(
            "test.Resource".to_owned(),
            std::collections::BTreeMap::from([
                ("unit".to_owned(), Type::text()),
                ("currency".to_owned(), Type::text().optional()),
            ]),
        )]),
        std::collections::BTreeMap::from([
            ("unit".to_owned(), Type::text()),
            ("maybe_unit".to_owned(), Type::text().optional()),
            (
                "resource".to_owned(),
                Type::Record("test.Resource".to_owned()),
            ),
            (
                "maybe_link".to_owned(),
                Type::Record("test.Resource".to_owned()).optional(),
            ),
        ]),
        EnvOptions::default(),
    )?;

    let check_inherited =
        |source: &str, expected: &Type| -> Result<InferredType, Vec<&'static str>> {
            let expr = Expression::compile(source).map_err(|_compile_error| vec![codes::SYNTAX])?;
            norn_expr::check_inherited_expression(&expr, &env, expected)
                .map_err(|diagnostics| diagnostics.iter().map(|d| d.code).collect())
        };

    // Strict checking keeps refusing non-null `== null`, `!= null`, and `??`.
    assert_eq!(
        check(&env, "input.unit == null", &Type::Bool),
        Err(vec![codes::CONSTANT_COMPARISON])
    );
    assert_eq!(
        check(&env, "input.unit != null", &Type::Bool),
        Err(vec![codes::CONSTANT_COMPARISON])
    );
    assert_eq!(
        check(&env, "null == input.unit", &Type::Bool),
        Err(vec![codes::CONSTANT_COMPARISON])
    );
    assert_eq!(
        check(&env, "input.unit ?? ''", &Type::text()),
        Err(vec![codes::TYPE_ERROR])
    );
    assert_eq!(
        check(&env, "input.resource.unit == null", &Type::Bool),
        Err(vec![codes::CONSTANT_COMPARISON])
    );
    assert_eq!(
        check(&env, "input.resource.unit ?? ''", &Type::text()),
        Err(vec![codes::TYPE_ERROR])
    );

    // Inherited checking accepts validly narrowed `T? -> T` null comparisons and fallbacks.
    assert_eq!(
        check_inherited("input.unit == null", &Type::Bool),
        Ok(InferredType::Bool)
    );
    assert_eq!(
        check_inherited("input.unit != null", &Type::Bool),
        Ok(InferredType::Bool)
    );
    assert_eq!(
        check_inherited("null == input.unit", &Type::Bool),
        Ok(InferredType::Bool)
    );
    assert_eq!(
        check_inherited("input.unit ?? ''", &Type::text()),
        Ok(InferredType::String)
    );
    assert_eq!(
        check_inherited(
            "((input.maybe_unit == null) == (input.resource.unit == null)) and ((input.maybe_unit ?? '') == (input.resource.unit ?? ''))",
            &Type::Bool,
        ),
        Ok(InferredType::Bool)
    );

    // Guarded inherited checking works cleanly whether the condition's path is still optional
    // or already narrowed to non-null on the specializing subtype.
    let narrowed_cond = Expression::compile("input.resource != null")?;
    let narrowed_body = Expression::compile(
        "(input.resource.unit == null) or ((input.resource.unit ?? '') == '')",
    )?;
    norn_expr::check_inherited_expression_under(&narrowed_body, &narrowed_cond, &env, &Type::Bool)
        .map_err(|errors| format!("narrowed guarded check failed: {errors:?}"))?;

    let optional_cond = Expression::compile("input.maybe_link != null")?;
    let optional_body = Expression::compile(
        "((input.unit == null) == (input.maybe_link.unit == null)) and ((input.unit ?? '') == (input.maybe_link.unit ?? ''))",
    )?;
    norn_expr::check_inherited_expression_under(&optional_body, &optional_cond, &env, &Type::Bool)
        .map_err(|errors| format!("optional guarded check failed: {errors:?}"))?;

    // Inherited checking STILL refuses literal `null` checks, mismatched fallbacks, and
    // unguarded nullable dereferences.
    assert_eq!(
        check_inherited("null == null", &Type::Bool),
        Err(vec![codes::CONSTANT_COMPARISON])
    );
    assert_eq!(
        check_inherited("null != null", &Type::Bool),
        Err(vec![codes::CONSTANT_COMPARISON])
    );
    assert_eq!(
        check_inherited("null ?? ''", &Type::text()),
        Err(vec![codes::TYPE_ERROR])
    );
    assert_eq!(
        check_inherited("input.unit ?? 42", &Type::text()),
        Err(vec![codes::TYPE_ERROR])
    );
    assert_eq!(
        check_inherited("input.unit ?? null", &Type::text()),
        Err(vec![codes::NULLABLE])
    );
    assert_eq!(
        check_inherited("input.maybe_link.unit == ''", &Type::Bool),
        Err(vec![codes::NULLABLE])
    );
    assert_eq!(
        check_inherited("input.maybe_unit == ''", &Type::Bool),
        Err(vec![codes::NULLABLE])
    );
    Ok(())
}

#[test]
fn explicit_null_guards_narrow_only_the_selected_branch() {
    let env = ZenTypeEnv::input_only(
        std::collections::BTreeMap::from([("amount".to_owned(), Type::Integer.optional())]),
        EnvOptions::default(),
    )
    .expect("environment");
    for source in [
        "input.amount != null and input.amount > 0",
        "input.amount == null or input.amount > 0",
        "input.amount == null ? false : input.amount > 0",
        "input.amount != null ? input.amount > 0 : false",
    ] {
        assert!(
            check(&env, source, &Type::Bool).is_ok(),
            "{source}: {:?}",
            check(&env, source, &Type::Bool)
        );
        for value in [Value::Null, Value::Number("2".parse().expect("number"))] {
            let expression = Expression::compile(source).expect("compile");
            let context = Value::object([("input", Value::object([("amount", value)]))]);
            assert!(
                expression
                    .evaluate_metered(&context, EvaluationBudget::new(1000))
                    .result
                    .is_ok()
            );
        }
    }
    for source in [
        "input.amount > 0",
        "input.amount != null or input.amount > 0",
        "input.amount == null and input.amount > 0",
        "input.amount != null ? false : input.amount > 0",
        "(input.amount != null and input.amount > 0) or input.amount > 1",
    ] {
        assert!(check(&env, source, &Type::Bool).is_err(), "{source}");
    }
}

#[test]
fn explicit_rounding_at_signed_ties_and_maximum_scale() {
    let env = ZenTypeEnv::input_only(std::collections::BTreeMap::new(), EnvOptions::default())
        .expect("env");
    let empty = Value::object([] as [(&str, Value); 0]);
    for (mode, positive_tie, negative_tie, max_scale_negative) in [
        ("refuse", None, None, None),
        ("toward_zero", Some("1"), Some("-1"), Some("-1")),
        ("half_even", Some("1"), Some("-1"), Some("-1")),
        (
            "half_away_from_zero",
            Some("1.01"),
            Some("-1.01"),
            Some("-1.000000000000000001"),
        ),
        (
            "floor",
            Some("1"),
            Some("-1.01"),
            Some("-1.000000000000000001"),
        ),
    ] {
        for (input, scale, expected) in [
            ("1.005", 2, positive_tie),
            ("-1.005", 2, negative_tie),
            ("-1.0000000000000000005", 18, max_scale_negative),
            ("-1.000000000000000001", 18, Some("-1.000000000000000001")),
        ] {
            let source = format!("round({input}, {scale}, '{mode}')");
            let expression = Expression::compile(&source).expect("compile");
            check_expression(&expression, &env, &Type::Number).expect("admit");
            let result = expression.evaluate_admitted_metered(
                &empty,
                EvaluationBudget::new(1000),
                &env,
                &Type::Number,
            );
            if let Some(expected) = expected {
                assert_eq!(
                    result.result.expect("evaluate").into_value(),
                    Value::Number(expected.parse().expect("decimal")),
                    "{source}"
                );
            } else {
                assert!(result.result.is_err(), "{source}");
            }
        }
    }
    for source in ["round(1.005, 19, 'floor')", "round(1.005, 2, 'unknown')"] {
        let expression = Expression::compile(source);
        assert!(
            expression.is_err()
                || check_expression(&expression.expect("compile"), &env, &Type::Number).is_err()
        );
    }
}

#[test]
fn heterogeneous_patches_join_missing_fields_as_nullable() {
    let env = ZenTypeEnv::input_only(std::collections::BTreeMap::new(), EnvOptions::default())
        .expect("env");
    assert!(check(&env, "[{a: 1}, {}]", &Type::Json).is_ok());
    let source = "[{op: 'patch', objectType: 'Invoice', key: 'invoice', patch: {paid: 1, remaining: 2}}, {op: 'patch', objectType: 'Settlement', key: 'settlement', patch: {allocated: 1}}]";
    assert!(
        check(&env, source, &Type::Json).is_ok(),
        "{:?}",
        check(&env, source, &Type::Json)
    );
    // Missing members remain nullable; a heterogeneous list cannot establish
    // that every patch carries the invoice-only field.
    let unsafe_read = format!("map({source}, #.patch.paid + 1)");
    assert!(check(&env, &unsafe_read, &Type::Json).is_err());
}

/// A computed lookup returned into a nullable Decimal is
/// lowered to `(e) == null ? null : round((e), ..)`. The generated guard must
/// narrow the identical computed read, and the cost must stay finite.
#[test]
fn guarded_computed_lookup_reaches_nullable_decimal_output() {
    let env = ZenTypeEnv::input_only(
        std::collections::BTreeMap::from([
            ("kind".to_owned(), Type::enumeration(["sale", "refund"])),
            ("saleAmount".to_owned(), decimal(2)),
            ("refundAmount".to_owned(), decimal(2)),
        ]),
        EnvOptions::default(),
    )
    .expect("env");
    let output = decimal(2).optional();
    let amount = || Value::Number("12.34".parse().expect("decimal"));
    let context = |kind: &str| {
        Value::object([(
            "input",
            Value::object([
                ("kind", Value::String(kind.to_owned())),
                ("saleAmount", amount()),
                ("refundAmount", amount()),
            ]),
        )])
    };
    for source in [
        "({sale: input.saleAmount})[input.kind]",
        "({sale: input.saleAmount})[trim(input.kind)]",
        "({sale: input.saleAmount})[lower(trim(input.kind))] != null ? ({sale: input.saleAmount})[lower(trim(input.kind))] + input.refundAmount : null",
        "({sale: input.saleAmount})[input.kind] != null ? round(({sale: input.saleAmount})[input.kind], 2, 'floor') : null",
        "({sale: input.saleAmount})[input.kind] == null ? null : ({sale: input.saleAmount})[input.kind] + input.refundAmount",
    ] {
        let expression = Expression::compile(source).expect("compile");
        let checked = expression
            .check_typed(&env, &output)
            .unwrap_or_else(|diagnostics| panic!("{source}: {diagnostics:?}"));
        let units = checked.cost().units();
        assert!(
            units <= ResourceLimitProfile::norn_limits_v1().decide.fuel_units,
            "{source}: {units}"
        );
        let hit = expression
            .evaluate_typed_metered(
                &context("sale"),
                EvaluationBudget::new(units),
                &env,
                &output,
            )
            .result
            .unwrap_or_else(|error| panic!("{source}: {error:?}"))
            .into_value();
        assert!(matches!(hit, Value::Number(_)), "{source}: {hit:?}");
        let miss = expression
            .evaluate_typed_metered(
                &context("refund"),
                EvaluationBudget::new(units),
                &env,
                &output,
            )
            .result
            .unwrap_or_else(|error| panic!("{source}: {error:?}"))
            .into_value();
        assert_eq!(miss, Value::Null, "{source}");
    }
    assert_eq!(
        Expression::compile("({sale: input.saleAmount})[input.kind]")
            .expect("compile")
            .evaluate_typed_metered(&context("sale"), EvaluationBudget::default(), &env, &output)
            .result
            .expect("evaluate")
            .into_value(),
        amount()
    );
    // Negative: no guard, a guard on a different read, or a guard that does
    // not hold in the selected branch never lets `null` reach arithmetic or
    // an explicit rounding site; the refusal is a type finding, not fuel.
    for source in [
        "round(({sale: input.saleAmount})[input.kind], 2, 'floor')",
        "({sale: input.saleAmount})[input.kind] + input.refundAmount",
        "({sale: input.saleAmount})[trim(input.kind)] != null ? ({sale: input.saleAmount})[lower(input.kind)] + input.refundAmount : null",
        "({sale: input.saleAmount})[input.kind] != null ? ({sale: input.refundAmount})[input.kind] + input.refundAmount : null",
        "({sale: input.saleAmount})[input.kind] != null ? null : ({sale: input.saleAmount})[input.kind] + input.refundAmount",
        "({sale: input.saleAmount})[input.kind] != null or ({sale: input.saleAmount})[input.kind] > input.refundAmount ? input.refundAmount : null",
    ] {
        let found = check(&env, source, &output).expect_err(source);
        assert!(found.contains(&codes::NULLABLE), "{source}: {found:?}");
        assert!(
            !found.contains(&codes::COST_EXCEEDS_BUDGET),
            "{source}: {found:?}"
        );
    }
}

/// The exact ZEN text `norn-authoring` renders for
/// guarded action preconditions (`action_precondition_null_guards_narrow_like_zen`)
/// narrows here too, and the unguarded renderings refuse as nullable.
#[test]
fn authoring_rendered_null_guards_admit_in_zen() {
    let guarded = [
        "(input.amount != null) and (input.amount > 0)",
        "(input.amount == null) or (input.amount > 0)",
        "(input.amount != null) ? (input.amount > 0) : false",
    ];
    let unguarded = [
        "input.amount > 0",
        "(input.amount != null) or (input.amount > 0)",
        "(input.amount == null) and (input.amount > 0)",
        "(input.amount != null) ? false : (input.amount > 0)",
        "((input.amount != null) and (input.amount > 0)) or (input.amount > 1)",
    ];
    for amount in [Type::Integer, decimal(2)] {
        let env = ZenTypeEnv::input_only(
            std::collections::BTreeMap::from([("amount".to_owned(), amount.clone().optional())]),
            EnvOptions::default(),
        )
        .expect("env");
        for source in guarded {
            let found = check(&env, source, &Type::Bool);
            if matches!(amount, Type::Integer) {
                assert!(found.is_ok(), "{source}: {found:?}");
            }
            assert!(
                found
                    .as_ref()
                    .err()
                    .is_none_or(|found_codes| !found_codes.contains(&codes::NULLABLE)),
                "{amount} {source}: {found:?}"
            );
            for value in [Value::Null, Value::Number("2".parse().expect("number"))] {
                let context = Value::object([("input", Value::object([("amount", value)]))]);
                let result = Expression::compile(source)
                    .expect("compile")
                    .evaluate_metered(&context, EvaluationBudget::new(1000))
                    .result;
                assert!(result.is_ok(), "{source}: {result:?}");
            }
        }
        for source in unguarded {
            let found = check(&env, source, &Type::Bool).expect_err(source);
            assert!(
                found.contains(&codes::NULLABLE),
                "{amount} {source}: {found:?}"
            );
        }
    }
}

#[test]
fn guarded_cross_root_dynamic_currency_narrows_and_unguarded_or_mismatched_fail_closed() {
    let currency_source = Some(norn_ir::metric::DimensionPath {
        links: Vec::new(),
        property: norn_ir::PropertyId("currency".into()),
    });
    let money = Type::Decimal {
        scale: 2,
        unit: None,
        currency_source,
        per_unit: None,
        rounding: norn_ir::Rounding::Refuse,
    };
    let records = std::collections::BTreeMap::from([
        (
            "canon.SettlementObservation".to_owned(),
            fields([
                ("currency", Type::enumeration(["EGP", "USD", "EUR"])),
                ("amount", money.clone()),
            ]),
        ),
        (
            "cash.Payout".to_owned(),
            fields([
                ("currency", Type::enumeration(["EGP"])),
                ("amount", money.clone()),
            ]),
        ),
        (
            "cash.MultiCurrencyPayout".to_owned(),
            fields([
                ("currency", Type::enumeration(["EGP", "USD"])),
                ("amount", money.clone()),
            ]),
        ),
        (
            "cash.Other".to_owned(),
            fields([
                ("currency", Type::enumeration(["EGP", "USD"])),
                ("amount", money.clone()),
            ]),
        ),
    ]);
    let env = ZenTypeEnv::input_only_with_records(
        records,
        fields([
            ("obs", Type::Record("canon.SettlementObservation".into())),
            ("payout", Type::Record("cash.Payout".into())),
            (
                "dynamic_payout",
                Type::Record("cash.MultiCurrencyPayout".into()),
            ),
            ("other", Type::Record("cash.Other".into())),
            (
                "observations",
                Type::Record("canon.SettlementObservation".into()).list(),
            ),
        ]),
        EnvOptions::default(),
    )
    .expect("cross-root currency env");

    let env = env
        .bind_operand("obs", Type::Record("canon.SettlementObservation".into()))
        .expect("bind obs")
        .bind_operand("payout", Type::Record("cash.Payout".into()))
        .expect("bind payout")
        .bind_operand(
            "dynamic_payout",
            Type::Record("cash.MultiCurrencyPayout".into()),
        )
        .expect("bind dynamic_payout")
        .bind_operand("other", Type::Record("cash.Other".into()))
        .expect("bind other")
        .bind_operand(
            "observations",
            Type::Record("canon.SettlementObservation".into()).list(),
        )
        .expect("bind observations");

    for admitted in [
        "obs.currency == payout.currency and obs.amount == payout.amount",
        "payout.currency == obs.currency and obs.amount == payout.amount",
        "obs.currency == 'EGP' and obs.amount == payout.amount",
        "obs.currency == payout.currency ? obs.amount == payout.amount : false",
        "obs.currency != payout.currency or obs.amount == payout.amount",
        "obs.currency == dynamic_payout.currency and obs.amount == dynamic_payout.amount",
        "obs.currency == 'EGP' and dynamic_payout.currency == 'EGP' and obs.amount == dynamic_payout.amount",
    ] {
        let result = Expression::compile(admitted)
            .expect("compile")
            .check_typed(&env, &Type::Bool);
        assert!(result.is_ok(), "{admitted} must admit: {result:?}");
    }

    // Closures are outside the exact scaled VM function set (`core.values.inexact`),
    // so guarded element comparisons must not emit `core.values.unit_mismatch`,
    // whereas unguarded element comparisons must fail closed with `core.values.unit_mismatch`.
    for guarded_closure in [
        "some(observations, #.currency == payout.currency and #.amount == payout.amount)",
        "some(observations, #.currency == dynamic_payout.currency and #.amount == dynamic_payout.amount)",
    ] {
        let err = Expression::compile(guarded_closure)
            .expect("compile")
            .check_typed_with(&env, &Type::Bool, &roomy_limits())
            .expect_err(guarded_closure);
        assert!(
            !err.iter().any(|d| d.code == codes::UNIT),
            "{guarded_closure} must not fail unit algebra, got: {err:?}"
        );
        assert!(
            err.iter().all(|d| d.code == "core.values.inexact"),
            "{guarded_closure} expected only exact-function gate core.values.inexact, got: {err:?}"
        );
    }
    let unguarded_closure_err =
        Expression::compile("some(observations, #.amount == payout.amount)")
            .expect("compile")
            .check_typed_with(&env, &Type::Bool, &roomy_limits())
            .expect_err("unguarded closure");
    assert!(
        unguarded_closure_err.iter().any(|d| d.code == codes::UNIT),
        "unguarded closure must fail closed with core.values.unit_mismatch, got: {unguarded_closure_err:?}"
    );

    for refused in [
        "obs.amount == payout.amount",
        "obs.amount == dynamic_payout.amount",
        "obs.currency == 'USD' and obs.amount == payout.amount",
        "obs.currency == 'EGP' and dynamic_payout.currency == 'USD' and obs.amount == dynamic_payout.amount",
        "obs.currency == payout.currency or obs.amount == payout.amount",
        "obs.amount == payout.amount and obs.currency == payout.currency",
        "obs.currency == dynamic_payout.currency and obs.amount == other.amount",
        "obs.currency == 'EGP' and obs.amount == dynamic_payout.amount",
        "obs.currency == 'EGP' and obs.currency == 'USD' and obs.amount == payout.amount",
        "obs.currency == payout.currency ? false : obs.amount == payout.amount",
    ] {
        let err = Expression::compile(refused)
            .expect("compile")
            .check_typed(&env, &Type::Bool)
            .expect_err(refused);
        assert!(
            err.iter().any(|d| d.code == codes::UNIT),
            "{refused} must fail closed with core.values.unit_mismatch, got: {err:?}"
        );
    }
}
