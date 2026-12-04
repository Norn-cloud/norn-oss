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

fn assert_rejects(self_type: &str, source: &str, expected: &Type, code: &str) {
    match check(&env_for(self_type), source, expected) {
        Ok(ty) => panic!("`{source}` must be rejected with {code}, but checked as {ty}"),
        Err(found) => assert!(
            found.contains(&code),
            "`{source}`: expected {code}, got {found:?}"
        ),
    }
}

fn decimal(scale: u64) -> Type {
    rounded(scale, norn_ir::Rounding::Refuse)
}

fn rounded(scale: u64, rounding: norn_ir::Rounding) -> Type {
    Type::Decimal {
        scale,
        unit: None,
        rounding,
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
    use InferredType::{Bool, Date, Number, String as Text, Timestamp};
    let text = Type::text();
    let money = decimal(2);
    let list = |ty| InferredType::List(Box::new(ty));
    let record = |entries: &[(&str, InferredType)]| {
        InferredType::Record(
            entries
                .iter()
                .map(|(key, ty)| ((*key).into(), ty.clone()))
                .collect(),
        )
    };
    let cases: &[(&str, &str, Type, InferredType)] = &[
        (SKU, "self.price * 2", money.clone(), Number),
        (SKU, "self.price / 2", money.clone(), Number),
        (SKU, "-self.price + 1", Type::Number, Number),
        (SKU, "self.status == 'active'", Type::Bool, Bool),
        (
            SKU,
            "self.stock > 0 and not self.is_taxable",
            Type::Bool,
            Bool,
        ),
        (SKU, "self.weight ?? 0", Type::Number, Number),
        (SKU, "self.weight == null", Type::Bool, Bool),
        (SKU, "upper(self.name)", text.clone(), Text),
        (SKU, "self.launched_at", text.clone(), Timestamp),
        (SKU, "self.launched_at", utc_timestamp(), Timestamp),
        (
            SKU,
            "self.launch_date",
            Type::Json,
            InferredType::Optional(Box::new(Date)),
        ),
        (
            SKU,
            "[self.launched_at, self.launched_at]",
            Type::Json,
            list(Timestamp),
        ),
        (
            SKU,
            "true ? self.launched_at : self.launched_at",
            Type::Json,
            Timestamp,
        ),
        (
            SKU,
            "{at: self.launched_at}",
            Type::Json,
            record(&[("at", Timestamp)]),
        ),
        (SKU, "self['price']", money.clone(), Number),
        (SKU, "len(self.name) >= 3", Type::Bool, Bool),
        (SKU, "round(self.price, 1)", Type::Number, Number),
        (SKU, "'a'", text.clone(), InferredType::Const("a".into())),
        (
            SKU,
            "self.stock > 0 ? 'in' : 'out'",
            text.clone(),
            InferredType::Enum(vec!["in".into(), "out".into()]),
        ),
        (ORDER, "self.customer.tier == 'gold'", Type::Bool, Bool),
        (ORDER, "len(self.lines) > 0", Type::Bool, Bool),
        (ORDER, "sum(map(self.lines, #.amount))", money, Number),
        (
            ORDER,
            "count(self.lines, #.quantity > 1)",
            Type::Integer,
            Number,
        ),
        (
            ORDER,
            "some(self.lines as line, line.quantity > 1)",
            Type::Bool,
            Bool,
        ),
        (ORDER, "(self.customer.note ?? '') == ''", Type::Bool, Bool),
        (
            ORDER,
            "map(self.customer.orders, #.customer.email)",
            text.list(),
            list(Text),
        ),
        (
            SKU,
            "{a: 1, b: [self.name]}",
            Type::Json,
            record(&[("a", Number), ("b", list(Text))]),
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
    use InferredType::{Bool, Date, Timestamp};
    let env = temporal_input_env();
    let date_list = InferredType::List(Box::new(Date));
    let record = InferredType::Record([("at".into(), Timestamp), ("date".into(), Date)].into());
    let dates = "[input.date_a, input.date_b]";
    for (source, output, inferred) in [
        ("input.date_a", Type::text(), Date),
        ("input.timestamp_utc", Type::text(), Timestamp),
        ("input.flag ? input.date_a : input.date_b", Type::Json, Date),
        (dates, Type::Json, date_list.clone()),
        (dates, Type::text().list(), date_list),
        (
            "{date: input.date_a, at: input.timestamp_utc}",
            Type::Json,
            record,
        ),
        ("input.date_a == input.date_b", Type::Bool, Bool),
        (
            "input.timestamp_utc == input.timestamp_offset",
            Type::Bool,
            Bool,
        ),
    ] {
        assert_eq!(check(&env, source, &output), Ok(inferred), "{source}");
    }
    assert_eq!(
        check(&env, "input.date_a", &uuid()),
        Err(vec![codes::RESULT_MISMATCH])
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
        let found = check(&env, source, &Type::Json).expect_err(source);
        assert!(found.contains(&codes::TYPE_ERROR), "{source}: {found:?}");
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

fn utc_timestamp() -> Type {
    Type::Timestamp {
        timezone: TimezonePolicy::Utc,
    }
}

fn uuid() -> Type {
    Type::Text {
        format: Some(TextFormat::Uuid),
    }
}

#[test]
fn destination_types_check_nullability_formats_and_literal_unions() {
    let optional_text = Type::text().optional();
    let cases = [
        (ORDER, "[]", Type::Integer.list(), true),
        (SKU, "self.stock > 0 ? [] : [1]", Type::Json, true),
        (SKU, "self.status", status(), true),
        (SKU, "'draft'", status(), true),
        (SKU, "self.stock > 0 ? 'active' : 'draft'", status(), true),
        (SKU, "'retired'", status(), false),
        (SKU, "self.name", status(), false),
        (SKU, "self.price", Type::Bool, false),
        (SKU, "self.name", Type::Integer, false),
        (SKU, "self.weight", decimal(3), false),
        (SKU, "self.weight", decimal(3).optional(), true),
        (SKU, "self.launch_date", Type::Date.optional(), true),
        (SKU, "'2026-01-01'", Type::Date, false),
        (SKU, "self.launched_at", uuid(), false),
        (SKU, "'2026-01-01T00:00:00Z'", utc_timestamp(), false),
        (SKU, "null", optional_text, true),
        (SKU, "null", Type::text(), false),
        (
            ORDER,
            "map(self.lines, #.quantity)",
            Type::Bool.list(),
            false,
        ),
    ];
    for (grain, source, ty, admitted) in cases {
        if admitted {
            assert!(
                check(&env_for(grain), source, &ty).is_ok(),
                "{source}: {ty}"
            );
        } else {
            assert_rejects(grain, source, &ty, codes::RESULT_MISMATCH);
        }
    }
    for (source, ty) in [("[]", Type::Json), ("len([])", Type::Number)] {
        assert_rejects(ORDER, source, &ty, codes::UNTYPED_EMPTY_LIST);
    }
    assert_rejects(
        SKU,
        "self.status == 'retired'",
        &Type::Bool,
        codes::CONSTANT_COMPARISON,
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
    assert_rejects(
        SKU,
        "actor.actorKind == 'robot'",
        &Type::Bool,
        codes::CONSTANT_COMPARISON,
    );
    for source in ["actor.email", "actor.userId", "actor.scope.region"] {
        assert_rejects(SKU, source, &Type::Json, codes::UNKNOWN_MEMBER);
    }
    assert_rejects(SKU, "actor[self.name]", &Type::Json, codes::DYNAMIC_READ);
    assert_rejects(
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

#[test]
fn checker_rule_tables() {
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
        assert!(
            check(&env_for(self_type), source, expected).is_ok(),
            "{source}"
        );
    }
    let rejected: &[(&str, &str)] = &[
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
        ("self.stock > 0 ? [1..2] : [3..4]", UNSUPPORTED_CONSTRUCT),
        (
            "d(self.launched_at, 'UTC') in [d(self.launched_at, 'UTC')..d(self.launched_at, 'UTC')]",
            SYNTAX,
        ),
    ];
    for (source, code) in rejected {
        assert_rejects(SKU, source, &Type::Json, code);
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
        assert_rejects(ORDER, source, &Type::Json, code);
    }
}

#[test]
fn diagnostic_spans_point_to_the_offending_operand() {
    let env = env_for(SKU);
    for (source, ty, code, span) in [
        (
            "self.stock > 0 and self.name",
            Type::Bool,
            "expr.type.error",
            (19, 28),
        ),
        (
            "1 + self.nope",
            Type::Number,
            codes::UNKNOWN_MEMBER,
            (4, 13),
        ),
    ] {
        let expr = Expression::compile(source).expect("compile");
        let diagnostics = check_expression(&expr, &env, &ty).expect_err(source);
        assert_eq!(diagnostics.len(), 1, "{source}: {diagnostics:?}");
        assert_eq!(
            (diagnostics[0].code, diagnostics[0].span),
            (code, span),
            "{source}"
        );
    }
}

#[test]
fn reads_obey_nullability_opacity_and_link_depth() {
    use codes::*;
    for (grain, source, ty, code) in [
        (SKU, "self.weight + 1", Type::Number, NULLABLE),
        (SKU, "self.weight > 1", Type::Bool, NULLABLE),
        (SKU, "len(self.launch_date)", Type::Number, NULLABLE),
        (SKU, "self.price ?? 0", Type::Number, TYPE_ERROR),
        (SKU, "self.weight ?? 'none'", Type::Json, TYPE_ERROR),
        (SKU, "self.price == null", Type::Bool, CONSTANT_COMPARISON),
        (
            ORDER,
            "map(self.lines, #.order.number)",
            Type::Json,
            NULLABLE,
        ),
        (SKU, "zzz + 1", Type::Number, UNKNOWN_VARIABLE),
        (SKU, "self.attributes", Type::Json, OPAQUE_READ),
        (
            SKU,
            "self.attributes.color == 'red'",
            Type::Bool,
            OPAQUE_READ,
        ),
        (SKU, "self", Type::Json, OPAQUE_READ),
        (
            ORDER,
            "map(self.customer.orders, len(#.customer.orders))",
            Type::Json,
            UNKNOWN_MEMBER,
        ),
    ] {
        assert_rejects(grain, source, &ty, code);
    }
    assert!(check(&env_for(SKU), "(self.weight ?? 0) > 1", &Type::Bool).is_ok());
    let model = Model::retail();
    let shallow =
        ZenTypeEnv::from_artifact_set(&model.definitions(), EnvOptions { max_link_depth: 1 })
            .expect("env")
            .bind_self(&name(ORDER))
            .expect("self");
    assert!(check(&shallow, "self.customer.email", &Type::text()).is_ok());
    assert_eq!(
        check(&shallow, "len(self.customer.orders)", &Type::Json),
        Err(vec![UNKNOWN_MEMBER])
    );
}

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
    use serde_json::json;
    let line = |quantity, amount| {
        json!({
            "quantity": quantity, "amount": amount, "order": null,
            "item": {"sku_code": "SKU-1", "name": "Widget", "order_lines": []}
        })
    };
    let long = "\u{390}".repeat(40_000); // Uppercase expansion is threefold in bytes.
    let mut contexts = Vec::new();
    for (name, price, weight, stock, date, lines, session, roles) in [
        ("", "0", None, 0, None, vec![], None, vec![]),
        (
            "Widget",
            "-12.50",
            Some("0.001"),
            3,
            Some("2024-02-29"),
            vec![line(1, 0.10), line(5, -3.0)],
            Some("s1"),
            vec!["admin", ""],
        ),
        (
            "  ümlaut ",
            "79228162514264.337593543950335",
            Some("0"),
            -1,
            None,
            vec![line(0, 0.0)],
            Some(""),
            vec!["x"],
        ),
        (
            "Widget",
            "1",
            Some("2"),
            5,
            None,
            (0..1_000)
                .map(|i| line(i % 7, if i % 2 == 0 { 1.5 } else { -2.0 }))
                .collect(),
            Some("s"),
            vec!["admin"],
        ),
        (
            &long,
            "1",
            None,
            1,
            None,
            vec![line(2, 1.0)],
            Some(long.as_str()),
            vec![long.as_str()],
        ),
        (
            "x",
            "1",
            None,
            0,
            None,
            vec![],
            None,
            (0..40_000)
                .map(|i| if i % 3 == 0 { "admin" } else { "" })
                .collect(),
        ),
    ] {
        let row = |doc| norn_ir::RuntimeValue::from_json(doc).expect("fixture JSON");
        let mut sku = row(json!({
            "sku_code": "SKU-1", "name": name, "status": "draft", "launch_date": date, "stock": stock,
            "shelf_life": "PT1S", "is_taxable": stock > 0, "launched_at": "2024-02-29T00:00:00Z", "order_lines": lines
        }));
        let norn_ir::RuntimeValue::Object(fields) = &mut sku else {
            panic!("sku fixture");
        };
        for (field, decimal) in [("price", Some(price)), ("weight", weight)] {
            fields.insert(
                field.into(),
                norn_ir::RuntimeValue::from_json_text(decimal.unwrap_or("null"))
                    .expect("exact amount"),
            );
        }
        let actor = row(json!({
            "actorKind": "system", "subjectId": "", "agentSessionId": session, "capability": "c", "roles": roles,
            "authMethod": "token", "scope": {"orgId": "o", "tenantId": null}
        }));
        let context = Value::object([
            ("self", Value::try_from(&sku).expect("sku")),
            ("actor", Value::try_from(&actor).expect("actor")),
        ]);
        assert!(
            within_slice_limits(&context),
            "{} byte context exceeds limits",
            slice_bytes(&context)
        );
        contexts.push(context);
    }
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
fn exact_sites_distinguish_admission_from_runtime_refusals() {
    let env = input_env([("amount", decimal(3))]);
    let context = input([("amount", number("1.005"))]);
    let budget = EvaluationBudget::default();
    let run = |source: &str, ty: &Type| {
        Expression::compile(source)
            .expect(source)
            .evaluate_typed_metered(&context, budget, &env, ty)
    };
    for (source, ty, expected) in [
        ("input.amount * 0.1 > 0", Type::Bool, Value::Bool(true)),
        (
            "input.amount",
            rounded(2, norn_ir::Rounding::HalfAwayFromZero),
            number("1.01"),
        ),
        ("null", decimal(2).optional(), Value::Null),
    ] {
        assert_eq!(
            run(source, &ty).result.expect(source).value(),
            &expected,
            "{source}"
        );
    }
    let source = "input.amount / 3 > 0";
    let attempt = run(source, &Type::Bool);
    assert!(attempt.result.is_err());
    assert_eq!(attempt.units_used, 0, "refuse before VM execution");
    let div = Expression::compile(source).expect(source);
    assert_inexact(&div, &env, &Type::Bool);
    assert!(
        run("round(input.amount, 2) > 0", &Type::Bool)
            .result
            .is_err()
    );
    assert!(run("null", &decimal(2)).result.is_err());
    for source in ["{amount: 1 / 3}", "{amount: 1.0005}"] {
        let expected = env.variables().get("input").expect("input record");
        Expression::compile(source)
            .expect(source)
            .check_typed(&env, expected)
            .expect(source);
        let attempt = run(source, expected);
        assert!(
            attempt.result.is_err() && attempt.units_used > 0,
            "{source}"
        );
    }

    let plain = input_env([("amount", Type::Number)]);
    let limits = ResourceLimitProfile::norn_limits_v1();
    assert!(
        !check_expression_with(&div, &plain, &Type::Bool, &limits)
            .expect("legacy")
            .uses_exact_arithmetic()
    );
    assert!(
        div.evaluate_typed_metered(&context, budget, &plain, &Type::Bool)
            .result
            .is_ok()
    );
}

#[test]
fn explicit_rounding_scopes_division_and_leaves_legacy_round_fuel_unchanged() {
    let env = input_env([("x", Type::Number)]);
    let budget = EvaluationBudget::default();
    let run = |source: &str, ty: &Type| {
        Expression::compile(source)
            .expect(source)
            .evaluate_typed_metered(&Value::Null, budget, &env, ty)
            .result
            .map(norn_expr::Evaluation::into_value)
    };
    for (source, ty, expected) in [
        (
            "round(1 / 3, 2, 'half_even') == 0.33",
            Type::Bool,
            Value::Bool(true),
        ),
        (
            "round(round(1 / 3, 3, 'half_even'), 2, 'toward_zero') == 0.33",
            Type::Bool,
            Value::Bool(true),
        ),
        (
            "round(1.005, 2)",
            rounded(2, norn_ir::Rounding::HalfAwayFromZero),
            number("1.01"),
        ),
    ] {
        assert_eq!(run(source, &ty), Ok(expected), "{source}");
    }
    for source in [
        "round(1 / 3, 2, 'refuse')",
        "round(1 / 0, 2, 'half_even')",
        "round(1 / 3, 2, 'half_even') + 1 / 3",
        "round((1 / 3) * 3, 2, 'half_even')",
    ] {
        assert!(run(source, &Type::Number).is_err(), "{source}");
    }
    let oversized = Expression::compile("round(1, 19)").expect("legacy syntax");
    assert!(
        oversized
            .check_typed(&env, &rounded(2, norn_ir::Rounding::HalfAwayFromZero))
            .is_err()
    );
    assert!(oversized.check_typed(&env, &Type::Number).is_ok());
    let legacy = Expression::compile("round(1.005, 2)")
        .expect("legacy round")
        .evaluate_metered(&Value::Null, budget);
    assert_eq!(legacy.units_used, 6);
    assert_eq!(
        legacy.result.expect("execute round").value(),
        &number("1.01")
    );
    for source in ["round(1, 2, 'unknown')", "round(1, 19, 'half_even')"] {
        assert!(Expression::compile(source).is_err(), "{source}");
    }
}

#[test]
fn division_sites_refuse_zero_and_meter_explicit_rounding() {
    let env = ZenTypeEnv::input_only(
        fields([("a", decimal(2)), ("b", decimal(2))]),
        EnvOptions::default(),
    )
    .expect("environment");
    for (source, ty, outcomes) in [
        ("input.a / input.b", decimal(2), &["2"][..]),
        (
            "round(input.a / input.b, 2, 'half_even')",
            Type::Number,
            &["2", "3"],
        ),
    ] {
        let expression = Expression::compile(source).expect("compile division");
        let checked = expression.check_typed(&env, &ty).expect("admit division");
        for denominator in ["0", "2", "3"] {
            let context = input([("a", number("1")), ("b", number(denominator))]);
            let attempt =
                expression.evaluate_typed_metered(&context, EvaluationBudget::default(), &env, &ty);
            assert_eq!(
                attempt.result.is_ok(),
                outcomes.contains(&denominator),
                "{source}, {denominator}"
            );
            assert!(
                attempt.units_used <= checked.cost().units(),
                "{source}, {denominator}"
            );
        }
    }
}

fn number(source: &str) -> Value {
    Value::Number(source.parse().expect("number fixture"))
}

fn input_env<const N: usize>(entries: [(&str, Type); N]) -> ZenTypeEnv {
    ZenTypeEnv::input_only(fields(entries), EnvOptions::default()).expect("input environment")
}

fn input<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::object([("input", Value::object(fields))])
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
fn exact_rate_checks_units_and_destination_types() {
    let (env, money) = rate_environment("USD", "g");
    let source = "input.rate * input.grams";
    let product = Expression::compile(source).expect(source);
    let admitted = product.check_typed(&env, &money).expect("rate product");
    assert!(admitted.uses_exact_arithmetic() && admitted.runtime_source().contains("round(("));
    let context = input([
        ("currency", Value::from("USD")),
        ("rate", number("15")),
        ("grams", number("20")),
        ("scalar", number("2")),
    ]);
    let value = product.evaluate_typed_metered(&context, EvaluationBudget::default(), &env, &money);
    assert_eq!(value.result.expect("evaluate").value(), &number("300"));

    let guard = Expression::compile("input.grams > 0").expect("compare with zero");
    let checked = guard
        .check_typed(&env, &Type::Bool)
        .expect("admit comparison");
    assert!(
        checked
            .notes()
            .iter()
            .any(|note| note.code == "core.values.literal_unit" && note.message.contains('g'))
    );

    let (wrong_unit, wrong_unit_money) = rate_environment("USD", "mg");
    for (source, environment, output) in [
        (source, &wrong_unit, &wrong_unit_money),
        (source, &env, &Type::Number),
        ("input.rate * input.rate", &env, &money),
        ("input.grams + input.scalar", &env, &money),
        ("input.scalar * input.grams", &env, &money),
    ] {
        assert!(
            Expression::compile(source)
                .expect(source)
                .check_typed(environment, output)
                .is_err(),
            "{source}"
        );
    }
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

fn self_env(
    type_name: &str,
    def: serde_json::Value,
) -> Result<ZenTypeEnv, Box<dyn std::error::Error>> {
    let object_types = [serde_json::from_value::<ObjectTypeDef>(def)?];
    let defs = norn_expr::EntityDefinitions {
        property_types: &[],
        interfaces: &[],
        object_types: &object_types,
        extensions: &[],
    };
    Ok(ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default())
        .map_err(|e| format!("env: {e:?}"))?
        .bind_self(&name(type_name))
        .map_err(|e| format!("bind_self: {e:?}"))?)
}

type Fixture<T> = Result<T, Box<dyn std::error::Error>>;

fn temporal_self() -> Fixture<ZenTypeEnv> {
    use serde_json::json;
    let properties: Vec<_> = [
        (json!({"kind": "integer"}), &["count"][..]),
        (json!({"kind": "decimal", "scale": 2}), &["hours"]),
        (json!({"kind": "boolean"}), &["flag", "other_flag"]),
        (json!({"kind": "date"}), &["start_date", "end_date"]),
        (json!({"kind": "text"}), &["local_wall", "code"]),
        (
            json!({"kind": "timestamp", "timezone": "utc"}),
            &[
                "start_ts",
                "end_ts",
                "other_start_ts",
                "other_end_ts",
                "one_sec_ts",
                "nano_start",
                "nano_end",
                "nano_other_start",
                "nano_other_end",
                "nano_gap_start",
                "nano_gap_end",
            ],
        ),
    ]
    .into_iter()
    .flat_map(|(ty, keys)| keys.iter().map(move |key| json!({"id": key, "type": ty})))
    .collect();
    self_env(
        "time.Shift",
        json!({"name": "time.Shift", "properties": properties}),
    )
}

fn shift_context(
    count: i64,
    hours: &str,
    start_date: &str,
    end_date: &str,
    flags: (bool, bool),
) -> Value {
    Value::object([(
        "self",
        Value::object([
            ("count", Value::from(count)),
            ("hours", number(hours)),
            ("flag", Value::from(flags.0)),
            ("other_flag", Value::from(flags.1)),
            ("start_date", Value::from(start_date)),
            ("end_date", Value::from(end_date)),
            ("start_ts", Value::from("2026-03-09T14:00:00Z")),
            ("end_ts", Value::from("2026-03-09T18:00:00Z")),
            ("other_start_ts", Value::from("2026-03-09T16:30:00Z")),
            ("other_end_ts", Value::from("2026-03-09T20:00:00Z")),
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
            ("local_wall", Value::from("2025-11-02T01:30:00")),
            ("code", Value::from("  Shift-Alpha-01  ")),
        ]),
    )])
}

fn shift(flags: (bool, bool), hours: &str) -> Value {
    shift_context(1, hours, "2026-01-01", "2026-01-05", flags)
}

fn assert_inexact(expr: &Expression, env: &ZenTypeEnv, ty: &Type) {
    let source = expr.source();
    let errors = expr.check_typed(env, ty).expect_err(source);
    assert!(
        errors.iter().any(|d| d.code == "core.values.inexact"),
        "{source}: {errors:?}"
    );
}

#[test]
fn exact_temporal_predicates_agree_at_typed_admitted_and_prepared_sites() -> Fixture<()> {
    let env = temporal_self()?;
    let ty = Type::Bool;
    let expr = Expression::compile(
        "((self.count >= 0) and ((self.hours >= 0.00) and (self.hours <= 24.00))) and (date(self.start_date) < date(self.end_date))",
    )?;
    let budget = EvaluationBudget::default();
    assert!(
        expr.check_typed(&env, &ty)
            .map_err(|e| format!("{e:?}"))?
            .uses_exact_arithmetic()
    );
    expr.check_admitted(&env, &ty)
        .map_err(|e| format!("{e:?}"))?;
    let prepared = expr.prepare_admitted(&env, &ty);
    for (count, hours, start, end, expected) in [
        (1, "8.50", "2026-01-01", "2026-01-02", true),
        (0, "0.00", "2026-01-01", "2026-12-31", true),
        (1, "24.00", "2026-01-02", "2026-01-02", false),
        (1, "8.50", "2026-01-05", "2026-01-02", false),
        (1, "24.01", "2026-01-01", "2026-01-02", false),
        (-1, "8.50", "2026-01-01", "2026-01-02", false),
    ] {
        let context = shift_context(count, hours, start, end, (true, false));
        for attempt in [
            expr.evaluate_typed_metered(&context, budget, &env, &ty),
            expr.evaluate_admitted_metered(&context, budget, &env, &ty),
            expr.evaluate_prepared(&prepared, &context, budget, &env, &ty),
        ] {
            assert_eq!(
                attempt.result?.value(),
                &Value::Bool(expected),
                "{count}, {hours}, {start}, {end}"
            );
        }
    }
    let invalid = shift_context(1, "8.50", "2026-02-30", "2026-03-01", (true, false));
    assert!(matches!(
        expr.evaluate_prepared(&prepared, &invalid, budget, &env, &ty)
            .result,
        Err(norn_expr::ExprError::Evaluation { .. })
    ));
    Ok(())
}

#[test]
fn exact_builtin_predicates_preserve_temporal_and_decimal_precision() -> Fixture<()> {
    let env = temporal_self()?;
    let budget = EvaluationBudget::default();
    let context = shift_context(2, "8.50", "2026-01-01", "2026-01-05", (true, false));
    let nanos = shift((true, false), "8.50");
    for (context, sources) in [
        (
            &context,
            &[
                "(self.hours > 0.00) and (timestamp(self.start_ts) < timestamp(self.end_ts))",
                "(self.hours > 0.00) and (days_between(date(self.start_date), date(self.end_date)) == 4)",
                "(self.hours > 0.00) and (add_days(date(self.start_date), self.count) == date('2026-01-03'))",
                "(self.hours * 3600 > 0) and (seconds_between(timestamp(self.start_ts), timestamp(self.end_ts)) == 14400)",
                "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), 14400) == timestamp(self.end_ts))",
                "(self.hours > 0.00) and intervals_overlap(timestamp(self.start_ts), timestamp(self.end_ts), timestamp(self.other_start_ts), timestamp(self.other_end_ts))",
                "(self.hours > 0.00) and (interval_gap_seconds(timestamp(self.start_ts), timestamp(self.end_ts), timestamp(self.other_start_ts), timestamp(self.other_end_ts)) == 0)",
                "(self.hours > 0.00) and (interval_intersection_seconds(timestamp(self.start_ts), timestamp(self.end_ts), timestamp(self.other_start_ts), timestamp(self.other_end_ts)) == 5400)",
                "(self.hours > 0.00) and (resolve_local_timestamp(self.local_wall, 'America/New_York', 'earlier') < resolve_local_timestamp(self.local_wall, 'America/New_York', 'later'))",
                "(self.hours > 0.00) and startsWith(self.code, '  Shift-')",
                "(self.hours > 0.00) and endsWith(self.code, '-01  ')",
                "(self.hours > 0.00) and contains(self.code, 'Alpha')",
                "(self.hours > 0.00) and (trim(self.code) == 'Shift-Alpha-01')",
                "(self.hours > 0.00) and (lower(self.code) == '  shift-alpha-01  ')",
                "(self.hours > 0.00) and (upper(take(self.code, 7)) == '  SHIFT')",
                "(self.hours > 0.00) and (join(tokens(self.code, 'alnum', 4, 8), '/') == 'Shift/Alpha/01')",
                "(self.hours > 0.00) and (len(split(self.code, '')) - 2 == 18)",
                "(self.hours > 0.00) and (round(seconds_between(timestamp(self.start_ts), timestamp(self.other_start_ts)) / 3600, 2, 'half_even') == 2.50)",
            ][..],
        ),
        (
            &nanos,
            &[
                "(self.hours > 0.00) and (seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)) == 1.0000005) and (seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)) > self.count)",
                "seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)) + self.hours == 9.5000005",
                "(self.hours > 0.00) and (seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)) * 2 == 2.000001)",
                "(self.hours > 0.00) and (interval_intersection_seconds(timestamp(self.nano_start), timestamp(self.nano_end), timestamp(self.nano_other_start), timestamp(self.nano_other_end)) == 0.5000005) and (interval_intersection_seconds(timestamp(self.nano_start), timestamp(self.nano_end), timestamp(self.nano_other_start), timestamp(self.nano_other_end)) < self.count)",
                "(interval_gap_seconds(timestamp(self.nano_start), timestamp(self.nano_end), timestamp(self.nano_gap_start), timestamp(self.nano_gap_end)) == 0.25) and (interval_gap_seconds(timestamp(self.nano_start), timestamp(self.nano_end), timestamp(self.nano_gap_start), timestamp(self.nano_gap_end)) + self.hours == 8.75)",
                "(self.hours > 0.00) and (add_days(date(self.start_date), round(self.hours / 2, 0, 'half_even')) == date('2026-01-05'))",
                "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), round(seconds_between(timestamp(self.nano_start), timestamp(self.nano_end)), 0, 'half_even')) == timestamp(self.one_sec_ts))",
            ][..],
        ),
    ] {
        for &source in sources {
            let expr = Expression::compile(source)?;
            assert!(
                expr.check_typed(&env, &Type::Bool)
                    .map_err(|e| format!("{source}: {e:?}"))?
                    .uses_exact_arithmetic(),
                "{source}"
            );
            assert_eq!(
                expr.evaluate_admitted_metered(context, budget, &env, &Type::Bool)
                    .result?
                    .value(),
                &Value::Bool(true),
                "{source}"
            );
        }
    }
    let decimal = rounded(2, norn_ir::Rounding::HalfEven);
    let elapsed = Expression::compile(
        "seconds_between(timestamp(self.start_ts), timestamp(self.other_start_ts)) / 3600",
    )?;
    elapsed
        .check_typed(&env, &decimal)
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        elapsed
            .evaluate_typed_metered(&context, budget, &env, &decimal)
            .result?
            .value(),
        &number("2.5")
    );

    for source in [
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
        "(self.hours > 0.00) and (add_days(date(self.start_date), self.hours / 2) == date('2026-01-05'))",
        "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), self.hours / 2) == timestamp(self.one_sec_ts))",
    ] {
        assert_inexact(&Expression::compile(source)?, &env, &Type::Bool);
    }
    let expr = Expression::compile("round(self.hours, 19)")?;
    assert_inexact(&expr, &env, &decimal);
    assert!(Expression::compile("round(self.hours, 19, 'half_even') >= 0").is_err());
    for source in [
        "avg([self.hours]) >= 0",
        "(self.hours > 0.00) and (add_days(date(self.start_date), 1.5) == date('2026-01-02'))",
        "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), 0.25) == timestamp(self.one_sec_ts))",
    ] {
        assert!(
            Expression::compile(source)?
                .check_typed(&env, &Type::Bool)
                .is_err(),
            "{source}"
        );
    }
    for source in [
        "contains([1, 2], 1)",
        "abs(1.5)",
        "floor(1.5)",
        "ceil(1.5)",
        "sum([1.5])",
    ] {
        assert!(
            Expression::compile(source)?
                .evaluate_exact_metered(&Value::Null, budget, None)
                .result
                .is_err(),
            "{source}"
        );
    }
    let fractional = shift((true, false), "1.50");
    for source in [
        "(self.hours > 0.00) and (add_days(date(self.start_date), self.hours) == date('2026-01-02'))",
        "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), self.hours) == timestamp(self.one_sec_ts))",
        "(self.hours > 0.00) and (add_seconds(timestamp(self.start_ts), seconds_between(timestamp(self.nano_start), timestamp(self.nano_end))) == timestamp(self.one_sec_ts))",
    ] {
        let expr = Expression::compile(source)?;
        expr.check_typed(&env, &Type::Bool)
            .map_err(|e| format!("{source}: {e:?}"))?;
        let actual = expr
            .evaluate_admitted_metered(&fractional, budget, &env, &Type::Bool)
            .result;
        assert!(
            matches!(actual, Err(norn_expr::ExprError::Evaluation { .. })),
            "{source}: {actual:?}"
        );
    }
    Ok(())
}

#[test]
fn exact_rounding_follows_ternary_arms_and_isolates_conditions_and_call_arguments() -> Fixture<()> {
    let env = temporal_self()?;
    let context = shift((true, false), "8.50");
    let budget = EvaluationBudget::default();
    let half_even_dest = rounded(2, norn_ir::Rounding::HalfEven);
    type TernaryCase<'a> = (&'a str, &'a Type, &'a [(bool, bool, &'a str)]);
    let ternary_cases: &[TernaryCase<'_>] = &[
        (
            "round(self.flag ? seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3 : 0, 2, 'half_even')",
            &Type::Number,
            &[(true, false, "0.33"), (false, false, "0")],
        ),
        (
            "round(self.flag ? 0 : seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3, 2, 'half_even')",
            &Type::Number,
            &[(false, false, "0.33"), (true, false, "0")],
        ),
        (
            "round(self.flag ? (self.other_flag ? seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3 : 2 / 3) : 5 / 3, 2, 'half_even')",
            &Type::Number,
            &[
                (true, true, "0.33"),
                (true, false, "0.67"),
                (false, true, "1.67"),
            ],
        ),
        (
            "self.flag ? seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3 : 2 / 3",
            &half_even_dest,
            &[(true, false, "0.33"), (false, false, "0.67")],
        ),
    ];
    for &(src, ty, runs) in ternary_cases {
        let compiled = Expression::compile(src)?;
        compiled
            .check_typed(&env, ty)
            .map_err(|e| format!("{src}: {e:?}"))?;
        for &(flag, other_flag, want) in runs {
            let v = compiled
                .evaluate_typed_metered(
                    &shift((flag, other_flag), "8.50"),
                    EvaluationBudget::default(),
                    &env,
                    ty,
                )
                .result?
                .into_value();
            assert_eq!(v, Value::Number(want.parse::<Number>()?), "{src}");
        }
    }

    for source in [
        "round((1 / 3 > 0) ? 1 : 2, 2, 'half_even')",
        "round((seconds_between(timestamp(self.start_ts), timestamp(self.one_sec_ts)) / 3 > 0) ? 1 : 2, 2, 'half_even')",
        "round((0.0000000000000000001 > 0) ? 1 : 2, 2, 'half_even')",
    ] {
        let expr = Expression::compile(source)?;
        assert_inexact(&expr, &env, &Type::Number);
        assert!(
            expr.evaluate_exact_metered(&context, budget, None)
                .result
                .is_err(),
            "{source}"
        );
    }
    assert!(
        Expression::compile("round(self.flag ? (1 / 3) * 3 : 0, 2, 'half_even')")?
            .evaluate_typed_metered(&context, budget, &env, &Type::Number)
            .result
            .is_err()
    );

    for source in [
        "round((1 / 2 > 0) ? 1 : 2, 2, 'half_even')",
        "round((round(1.25, 1) > 1) ? 1 : 2, 2, 'half_even')",
        "round(((self.flag ? 1 / 2 : 1) > 0) ? 1 : 2, 2, 'half_even')",
        "round(days_between(date(self.start_date), add_days(date(self.start_date), 1 / 2)), 2, 'half_even')",
        "round(days_between(date(self.start_date), add_days(date(self.start_date), round(1.25, 0))), 2, 'half_even')",
    ] {
        let expr = Expression::compile(source)?;
        assert_inexact(&expr, &env, &Type::Number);
        assert!(
            expr.evaluate_exact_metered(&context, budget, None)
                .result
                .is_err(),
            "{source}"
        );
        assert!(
            expr.evaluate_metered(&context, budget).result.is_err(),
            "{source}"
        );
    }
    let top_site = norn_ir::PropertyType::Decimal {
        additivity: norn_ir::PropertyAdditivity::Undeclared {},
        scale: norn_ir::WholeNumber(2),
        rounding: Some(norn_ir::Rounding::HalfEven),
        unit: None,
        currency_source: None,
        per_unit: None,
        unit_source: Vec::new(),
    };
    for src in [
        "(1 / 2 > 0) ? 1 : 2",
        "(round(1.25, 1) > 1) ? 1 : 2",
        "days_between(date(self.start_date), add_days(date(self.start_date), 1 / 2))",
    ] {
        assert!(
            Expression::compile(src)?
                .evaluate_exact_metered(&context, budget, Some(&top_site))
                .result
                .is_err(),
            "{src}"
        );
    }
    let top_ok = Expression::compile("self.flag ? 1 / 3 : 2")?
        .evaluate_exact_metered(&context, budget, Some(&top_site))
        .result?
        .into_value();
    assert_eq!(top_ok, number("0.33"));
    for (src, want) in [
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
        let c = Expression::compile(src)?;
        c.check_typed(&env, &Type::Number)
            .map_err(|e| format!("{src}: {e:?}"))?;
        let ex = c
            .evaluate_exact_metered(&context, budget, None)
            .result?
            .into_value();
        let ty = c
            .evaluate_typed_metered(&context, budget, &env, &Type::Number)
            .result?
            .into_value();
        let want_val = Value::Number(want.parse::<Number>()?);
        assert_eq!((ex, ty), (want_val.clone(), want_val));
    }
    Ok(())
}

#[test]
fn literal_table_lookup_admits_non_null_string_key_and_refuses_invalid_shapes()
-> Result<(), Box<dyn std::error::Error>> {
    let env = input_env([
        ("uom", Type::text()),
        ("maybe_uom", Type::text().optional()),
        ("qty", Type::Integer),
    ]);
    let lookup =
        Expression::compile("({'Nos': 'each', 'Kg': 'kg', 'Litre': 'l'})[input.uom] ?? input.uom")?;
    check_expression(&lookup, &env, &Type::text()).map_err(|errors| format!("{errors:?}"))?;
    for (uom, expected) in [
        ("Nos", "each"),
        ("Kg", "kg"),
        ("Litre", "l"),
        ("PALLET", "PALLET"),
    ] {
        let ctx = input([
            ("uom", Value::from(uom)),
            ("maybe_uom", Value::Null),
            ("qty", number("1")),
        ]);
        assert_eq!(
            lookup.evaluate(&ctx, EvaluationBudget::default())?.value(),
            &Value::from(expected)
        );
    }
    for (source, output, code) in [
        ("input[input.uom]", Type::Json, codes::DYNAMIC_READ),
        ("({})[input.uom]", Type::Json, codes::DYNAMIC_READ),
        (
            "({'Nos': 'each'})[input.maybe_uom] ?? 'each'",
            Type::text(),
            codes::NULLABLE,
        ),
        (
            "({'1': 'each'})[input.qty] ?? 'each'",
            Type::text(),
            codes::TYPE_ERROR,
        ),
        (
            "({'a': 'each', 'b': 1})[input.uom]",
            Type::Json,
            codes::TYPE_ERROR,
        ),
    ] {
        assert_eq!(check(&env, source, &output), Err(vec![code]), "{source}");
    }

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

    for (path, operations) in [
        ("input.unit", &["==", "!=", "??", "reverse"][..]),
        ("input.resource.unit", &["==", "??"][..]),
    ] {
        for &op in operations {
            let (source, ty, inferred, code) = match op {
                "??" => (
                    format!("{path} ?? ''"),
                    Type::text(),
                    InferredType::String,
                    codes::TYPE_ERROR,
                ),
                "reverse" => (
                    format!("null == {path}"),
                    Type::Bool,
                    InferredType::Bool,
                    codes::CONSTANT_COMPARISON,
                ),
                _ => (
                    format!("{path} {op} null"),
                    Type::Bool,
                    InferredType::Bool,
                    codes::CONSTANT_COMPARISON,
                ),
            };
            assert_eq!(check(&env, &source, &ty), Err(vec![code]), "{source}");
            assert_eq!(check_inherited(&source, &ty), Ok(inferred), "{source}");
        }
    }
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

    for (source, ty, code) in [
        ("null == null", Type::Bool, codes::CONSTANT_COMPARISON),
        ("null != null", Type::Bool, codes::CONSTANT_COMPARISON),
        ("null ?? ''", Type::text(), codes::TYPE_ERROR),
        ("input.unit ?? 42", Type::text(), codes::TYPE_ERROR),
        ("input.unit ?? null", Type::text(), codes::NULLABLE),
        ("input.maybe_link.unit == ''", Type::Bool, codes::NULLABLE),
        ("input.maybe_unit == ''", Type::Bool, codes::NULLABLE),
    ] {
        assert_eq!(check_inherited(source, &ty), Err(vec![code]), "{source}");
    }
    Ok(())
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
            let budget = EvaluationBudget::new(1000);
            let admitted =
                expression.evaluate_admitted_metered(&empty, budget, &env, &Type::Number);
            let typed = expression.evaluate_typed_metered(&empty, budget, &env, &Type::Number);
            for attempt in [admitted, typed] {
                assert_eq!(
                    attempt.result.ok().map(norn_expr::Evaluation::into_value),
                    expected.map(number),
                    "{source}"
                );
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
    let amount = || number("12.34");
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
    for (source, expected) in [
        ("({sale: input.saleAmount})[input.kind]", "12.34"),
        ("({sale: input.saleAmount})[trim(input.kind)]", "12.34"),
        (
            "({sale: input.saleAmount})[lower(trim(input.kind))] != null ? ({sale: input.saleAmount})[lower(trim(input.kind))] + input.refundAmount : null",
            "24.68",
        ),
        (
            "({sale: input.saleAmount})[input.kind] != null ? round(({sale: input.saleAmount})[input.kind], 2, 'floor') : null",
            "12.34",
        ),
        (
            "({sale: input.saleAmount})[input.kind] == null ? null : ({sale: input.saleAmount})[input.kind] + input.refundAmount",
            "24.68",
        ),
    ] {
        let expression = Expression::compile(source).expect("compile");
        let checked = expression
            .check_typed(&env, &output)
            .unwrap_or_else(|d| panic!("{source}: {d:?}"));
        let units = checked.cost().units();
        assert!(
            units <= ResourceLimitProfile::norn_limits_v1().decide.fuel_units,
            "{source}: {units}"
        );
        for (kind, expected) in [("sale", number(expected)), ("refund", Value::Null)] {
            let attempt = expression.evaluate_typed_metered(
                &context(kind),
                EvaluationBudget::new(units),
                &env,
                &output,
            );
            assert_eq!(
                attempt.result.expect(source).value(),
                &expected,
                "{source} at {kind}"
            );
        }
    }

    // Only the identical read is narrowed in the guarded branch.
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

/// Test the authoring renderings and the equivalent compact spelling.
#[test]
fn null_guards_narrow_only_the_selected_branch() {
    let guarded = [
        ("input.amount != null and input.amount > 0", false, false),
        ("input.amount == null or input.amount > 0", false, true),
        (
            "input.amount == null ? false : input.amount > 0",
            false,
            false,
        ),
        (
            "input.amount != null ? input.amount > 0 : false",
            false,
            false,
        ),
        ("(input.amount != null) and (input.amount > 0)", true, false),
        ("(input.amount == null) or (input.amount > 0)", true, true),
        (
            "(input.amount != null) ? (input.amount > 0) : false",
            true,
            false,
        ),
    ];
    let unguarded = [
        "input.amount > 0",
        "input.amount != null or input.amount > 0",
        "input.amount == null and input.amount > 0",
        "input.amount != null ? false : input.amount > 0",
        "(input.amount != null and input.amount > 0) or input.amount > 1",
        "(input.amount != null) or (input.amount > 0)",
        "(input.amount == null) and (input.amount > 0)",
        "(input.amount != null) ? false : (input.amount > 0)",
        "((input.amount != null) and (input.amount > 0)) or (input.amount > 1)",
    ];
    for ty in [Type::Integer, decimal(2)] {
        let env = ZenTypeEnv::input_only(
            fields([("amount", ty.clone().optional())]),
            EnvOptions::default(),
        )
        .expect("env");
        for (source, rendered, null_result) in guarded {
            if ty != Type::Integer && !rendered {
                continue;
            }
            let found = check(&env, source, &Type::Bool);
            assert!(ty != Type::Integer || found.is_ok(), "{source}: {found:?}");
            assert!(
                found
                    .as_ref()
                    .err()
                    .is_none_or(|codes| !codes.contains(&codes::NULLABLE)),
                "{ty} {source}: {found:?}"
            );
            let expr = Expression::compile(source).expect("compile");
            for (value, expected) in [
                (Value::Null, null_result),
                (number("-2"), false),
                (number("2"), true),
            ] {
                let evaluated = expr
                    .evaluate(&input([("amount", value)]), EvaluationBudget::new(1000))
                    .expect(source);
                assert_eq!(evaluated.value(), &Value::Bool(expected), "{source}");
            }
        }
        for source in unguarded {
            let found = check(&env, source, &Type::Bool).expect_err(source);
            assert!(found.contains(&codes::NULLABLE), "{ty} {source}: {found:?}");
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
    let rec = |codes: &[&str]| {
        fields([
            ("currency", Type::enumeration(codes.iter().copied())),
            ("amount", money.clone()),
        ])
    };
    let records = std::collections::BTreeMap::from([
        (
            "canon.SettlementObservation".to_owned(),
            rec(&["EGP", "USD", "EUR"]),
        ),
        ("cash.Payout".to_owned(), rec(&["EGP"])),
        ("cash.MultiCurrencyPayout".to_owned(), rec(&["EGP", "USD"])),
        ("cash.Other".to_owned(), rec(&["EGP", "USD"])),
    ]);
    let bindings = [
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
    ];
    let mut env = ZenTypeEnv::input_only_with_records(
        records,
        fields(bindings.clone()),
        EnvOptions::default(),
    )
    .expect("cross-root currency env");
    for (k, ty) in bindings {
        env = env.bind_operand(k, ty).expect(k);
    }

    for admitted in [
        "obs.currency == payout.currency and obs.amount == payout.amount",
        "payout.currency == obs.currency and obs.amount == payout.amount",
        "obs.currency == 'EGP' and obs.amount == payout.amount",
        "obs.currency == payout.currency ? obs.amount == payout.amount : false",
        "obs.currency != payout.currency or obs.amount == payout.amount",
        "obs.currency == dynamic_payout.currency and obs.amount == dynamic_payout.amount",
        "obs.currency == 'EGP' and dynamic_payout.currency == 'EGP' and obs.amount == dynamic_payout.amount",
    ] {
        let res = Expression::compile(admitted)
            .expect("compile")
            .check_typed(&env, &Type::Bool);
        assert!(res.is_ok(), "{admitted} must admit: {res:?}");
    }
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
            "{guarded_closure}: {err:?}"
        );
        assert!(
            err.iter().all(|d| d.code == "core.values.inexact"),
            "{guarded_closure}: {err:?}"
        );
    }
    let unguarded = Expression::compile("some(observations, #.amount == payout.amount)")
        .expect("compile")
        .check_typed_with(&env, &Type::Bool, &roomy_limits())
        .expect_err("unguarded closure");
    assert!(
        unguarded.iter().any(|d| d.code == codes::UNIT),
        "{unguarded:?}"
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
            "{refused}: {err:?}"
        );
    }
}
