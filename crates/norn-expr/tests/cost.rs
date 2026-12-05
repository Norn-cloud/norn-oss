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

//! The structural bounds and the static cost bound of
//! `norn-expr/4`, and the always-metered evaluation budget.
//!
//! Over-bound source, depth, node, literal, closure-nesting, and
//! nested-iteration fixtures are rejected with stable codes; the estimate is
//! exact for straight-line literal expressions (so the per-opcode model
//! matches zen's compiler) and reported in the rejection message. The
//! generated soundness checks in `tests/check.rs` and `tests/corpus.rs`
//! evaluate every admitted expression under a budget of exactly its estimate.

use std::collections::BTreeMap;

use super::support::{env_for, roomy_limits, within_slice_limits};
use norn_expr::check::codes;
use norn_expr::{
    CostEstimate, EnvOptions, EvaluationBudget, ExprError, Expression, Number, RootCostBounds,
    Type, UnaryTest, Value, ZenTypeEnv, check_expression_with, check_expression_with_root_bounds,
    check_unary_with,
};
use norn_ir::ResourceLimitProfile;

const SKU: &str = "retail.Sku";
fn limits() -> ResourceLimitProfile {
    ResourceLimitProfile::norn_limits_v1()
}

fn estimate(self_type: &str, source: &str) -> Result<CostEstimate, Vec<&'static str>> {
    let expr = Expression::compile(source).unwrap_or_else(|err| panic!("{source}: {err}"));
    check_expression_with(&expr, &env_for(self_type), &Type::Json, &limits())
        .map(|checked| checked.cost())
        .map_err(|diagnostics| diagnostics.iter().map(|d| d.code).collect())
}

fn independent_roots_environment() -> ZenTypeEnv {
    ZenTypeEnv::input_only_with_records(
        BTreeMap::from([
            (
                "test.Slice".to_owned(),
                BTreeMap::from([("body".to_owned(), Type::text())]),
            ),
            (
                "test.Item".to_owned(),
                BTreeMap::from([("ok".to_owned(), Type::Bool)]),
            ),
        ]),
        BTreeMap::from([
            ("body".to_owned(), Type::text()),
            (
                "items".to_owned(),
                Type::Record("test.Item".to_owned()).list(),
            ),
        ]),
        EnvOptions::default(),
    )
    .expect("input environment")
    .bind_operand("slice", Type::Record("test.Slice".to_owned()))
    .expect("slice")
    .bind_operand("body", Type::text())
    .expect("flat alias")
}

fn independent_root_bounds() -> BTreeMap<String, RootCostBounds> {
    let limits = limits();
    let input = RootCostBounds {
        max_canonical_bytes: limits.envelope.max_output_bytes,
        max_records: u64::MAX,
    };
    BTreeMap::from([
        ("input".to_owned(), input),
        ("body".to_owned(), input),
        (
            "slice".to_owned(),
            RootCostBounds {
                max_canonical_bytes: limits.slice.max_canonical_bytes,
                max_records: u64::from(limits.slice.max_records),
            },
        ),
    ])
}

#[test]
fn independent_root_costs_bound_near_cap_reads_and_derived_values() {
    let env = independent_roots_environment();
    let bounds = independent_root_bounds();
    let input = Value::object([("body", Value::from("i".repeat(32 * 1024 - 64)))]);
    let slice = Value::object([("body", Value::from("s".repeat(256 * 1024 - 64)))]);
    assert!(canonical_bytes(&input) <= 32 * 1024);
    assert!(canonical_bytes(&slice) <= 256 * 1024);
    let context = Value::object([("input", input), ("slice", slice)]);
    for source in [
        "len(input.body) + len(slice.body)",
        "input.body + slice.body",
        "{a: input, b: slice}",
        "true ? input.body : slice.body",
        "map([1, 2], input.body + slice.body)",
    ] {
        let expression = Expression::compile(source).expect("compile");
        let bound = check_expression_with_root_bounds(
            &expression,
            &env,
            &Type::Json,
            &roomy_limits(),
            &bounds,
        )
        .expect("check")
        .cost()
        .units();
        let used = expression
            .evaluate(&context, EvaluationBudget::new(bound))
            .unwrap_or_else(|error| panic!("{source}: {error}; bound {bound}"))
            .units_used();
        assert!(used <= bound, "{source}: metered {used}, bound {bound}");
        if source == "len(input.body) + len(slice.body)" {
            let pooled = check_expression_with(&expression, &env, &Type::Json, &limits())
                .expect("legacy pooled context")
                .cost()
                .units();
            assert!(used > pooled, "independent roots must add their bytes");
        }
    }
}

#[test]
fn input_record_lists_use_their_byte_cap_in_closures_and_result_copies() {
    let env = independent_roots_environment();
    let bounds = independent_root_bounds();
    let input = Value::object([(
        "items",
        Value::Array(vec![Value::object([("ok", Value::Bool(true))]); 2_000]),
    )]);
    assert!(canonical_bytes(&input) <= 32 * 1024);
    let context = Value::object([("input", input)]);
    for source in [
        "count(input.items, #.ok)",
        "map(input.items, #.ok)",
        "filter(input.items, #.ok)",
    ] {
        let expression = Expression::compile(source).expect("compile");
        let bound =
            check_expression_with_root_bounds(&expression, &env, &Type::Json, &limits(), &bounds)
                .expect("byte-bounded input list")
                .cost()
                .units();
        let used = expression
            .evaluate(&context, EvaluationBudget::new(bound))
            .unwrap_or_else(|error| panic!("{source}: {error}; bound {bound}"))
            .units_used();
        assert!(used <= bound, "{source}: metered {used}, bound {bound}");
        if source == "count(input.items, #.ok)" {
            let slice_record_bound =
                check_expression_with(&expression, &env, &Type::Json, &limits())
                    .expect("default slice record cap")
                    .cost()
                    .units();
            assert!(
                used > slice_record_bound,
                "input allows more than 1,000 records"
            );
        }
    }
}

#[test]
fn record_list_bounds_remain_sound_after_a_conditional_loses_root_provenance() {
    let records = BTreeMap::from([
        (
            "test.Item".to_owned(),
            BTreeMap::from([("ok".to_owned(), Type::Bool)]),
        ),
        (
            "test.Group".to_owned(),
            BTreeMap::from([(
                "items".to_owned(),
                Type::Record("test.Item".to_owned()).list(),
            )]),
        ),
    ]);
    let env = ZenTypeEnv::input_only_with_records(
        records,
        BTreeMap::from([
            ("group".to_owned(), Type::Record("test.Group".to_owned())),
            ("other".to_owned(), Type::Record("test.Group".to_owned())),
        ]),
        EnvOptions::default(),
    )
    .expect("group environment");
    let input = Value::object([
        (
            "group",
            Value::object([(
                "items",
                Value::Array(vec![Value::object([("ok", Value::Bool(true))]); 2_000]),
            )]),
        ),
        ("other", Value::object([("items", Value::Array(vec![]))])),
    ]);
    assert!(canonical_bytes(&input) <= 32 * 1024);
    let context = Value::object([("input", input)]);
    let expression = Expression::compile("count((true ? input.group : input.other).items, #.ok)")
        .expect("compile");
    let bound = check_expression_with_root_bounds(
        &expression,
        &env,
        &Type::Json,
        &roomy_limits(),
        &independent_root_bounds(),
    )
    .expect("conservative bound after origin loss")
    .cost()
    .units();
    let used = expression
        .evaluate(&context, EvaluationBudget::new(bound))
        .expect("input record list exceeds slice record count but fits proof")
        .units_used();
    assert!(used <= bound);
}

fn compile_rejects(source: &str, code: &str) {
    match Expression::compile(source) {
        Err(ExprError::Compile { message }) => assert!(message.contains(code), "{message}"),
        other => panic!("expected a compile error with {code}, got {other:?}"),
    }
}

/// Timestamp wire output has a conservative 30-byte copy bound, while
/// canonical AutoSi formatting emits 20, 24, 27, or 30 bytes. These variable
/// widths and a second-boundary carry must stay below the static estimate.
#[test]
fn temporal_timestamp_copy_estimate_bounds_canonical_widths() {
    for (source, expected) in [
        ("timestamp('2026-01-01T00:00:00Z')", "2026-01-01T00:00:00Z"),
        (
            "timestamp('2026-01-01T00:00:00.123Z')",
            "2026-01-01T00:00:00.123Z",
        ),
        (
            "timestamp('2026-01-01T00:00:00.123456Z')",
            "2026-01-01T00:00:00.123456Z",
        ),
        (
            "timestamp('2026-01-01T00:00:00.123456789Z')",
            "2026-01-01T00:00:00.123456789Z",
        ),
        (
            "timestamp('2026-01-01T00:00:00.123000000Z')",
            "2026-01-01T00:00:00.123Z",
        ),
        (
            "add_seconds(timestamp('2026-01-01T00:00:00.125Z'), 2)",
            "2026-01-01T00:00:02.125Z",
        ),
        (
            "add_seconds(timestamp('2026-01-01T00:00:00.999Z'), 1)",
            "2026-01-01T00:00:01.999Z",
        ),
    ] {
        let expr = Expression::compile(source).expect("compile");
        let bound = check_expression_with(&expr, &env_for(SKU), &Type::Json, &limits())
            .unwrap_or_else(|d| panic!("`{source}`: {d:?}"))
            .cost()
            .units();
        let context = Value::object::<String>([]);
        let evaluation = expr
            .evaluate(&context, EvaluationBudget::new(bound))
            .unwrap_or_else(|err| panic!("`{source}` (estimate {bound}): {err}"));
        assert_eq!(evaluation.value(), &Value::from(expected), "`{source}`");
        assert!(
            evaluation.units_used() <= bound,
            "`{source}`: metered {}, estimated {bound}",
            evaluation.units_used()
        );
    }
}

/// The estimate bounds slice reads at the byte cap: one 240 KB string read
/// twice, lower-casing that grows it by half (`İ`, 2 bytes, lower-cases to
/// 3), and a long result, whose copy out of the evaluator is charged.
#[test]
fn estimate_bounds_max_size_slice_strings() {
    let name = "\u{130}".repeat(120_000);
    let context = Value::object([(
        "self",
        Value::object([
            ("sku_code", Value::from("S")),
            ("name", Value::from(name.as_str())),
            ("price", Value::Number(Number::from(1))),
            ("weight", Value::Null),
            ("status", Value::from("draft")),
            ("launched_at", Value::from("2024-02-29T00:00:00Z")),
            ("launch_date", Value::Null),
            ("shelf_life", Value::from("PT1S")),
            ("is_taxable", Value::Bool(true)),
            ("stock", Value::from(1_i64)),
            ("order_lines", Value::Array(Vec::new())),
        ]),
    )]);
    assert!(within_slice_limits(&context));
    for source in [
        "self.name == self.name",
        "len(lower(self.name))",
        "len(split(self.name, '')) - 2",
        "contains(lower(self.name), self.sku_code)",
        "lower(self.name)",
    ] {
        let expr = Expression::compile(source).expect("compile");
        let bound = check_expression_with(&expr, &env_for(SKU), &Type::Json, &limits())
            .unwrap_or_else(|d| panic!("`{source}`: {d:?}"))
            .cost()
            .units();
        let used = expr
            .evaluate(&context, EvaluationBudget::new(bound))
            .unwrap_or_else(|err| panic!("`{source}` (estimate {bound}): {err}"))
            .units_used();
        assert!(
            used <= bound,
            "`{source}`: metered {used}, estimated {bound}"
        );
        assert!(
            used > 200_000,
            "`{source}` should read the long name: {used}"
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
    Value::object([(
        "actor",
        Value::object([
            ("actorKind", Value::from("user")),
            ("subjectId", Value::from("u")),
            ("agentSessionId", Value::Null),
            ("capability", Value::from("c")),
            ("roles", Value::Array(roles)),
            ("authMethod", Value::from(auth_method)),
            (
                "scope",
                Value::object([("orgId", Value::from("o")), ("tenantId", Value::Null)]),
            ),
        ]),
    )])
}

fn bound_and_use(source: &str, context: &Value) -> (u64, u64) {
    let expr = Expression::compile(source).expect("compile");
    let bound = check_expression_with(&expr, &env_for(SKU), &Type::Json, &limits())
        .unwrap_or_else(|d| panic!("`{source}`: {d:?}"))
        .cost()
        .units();
    let used = expr
        .evaluate(context, EvaluationBudget::new(bound))
        .unwrap_or_else(|err| panic!("`{source}` (estimate {bound}): {err}"))
        .units_used();
    (used, bound)
}

/// Of (critical): Norn1 canonicalization NFC-normalizes
/// strings, so a slice within the canonical byte cap can carry longer raw
/// strings (`e` + U+0301 is 3 bytes, NFC `é` is 2). The evaluator reads its
/// inputs in NFC, the canonical form, so the byte premise holds.
#[test]
fn evaluator_inputs_are_nfc_normalized_so_canonical_bytes_bound_them() {
    let decomposed = "e\u{301}".repeat(100_000);
    let context = actor_with(&decomposed, Vec::new());
    let canonical = canonical_bytes(&context);
    assert!(
        canonical as u64 <= limits().slice.max_canonical_bytes,
        "{canonical} canonical bytes"
    );
    assert!(
        decomposed.len() > canonical,
        "raw bytes exceed canonical bytes"
    );
    let (used, bound) = bound_and_use("actor.authMethod == actor.authMethod", &context);
    assert!(used <= bound, "metered {used}, estimated {bound}");
    assert!(
        used > 400_000,
        "reads the 200,000-byte NFC string twice: {used}"
    );
    let expr = Expression::compile("actor.authMethod").expect("compile");
    let value = expr
        .evaluate(&context, EvaluationBudget::default())
        .expect("evaluate")
        .into_value();
    assert_eq!(value, Value::from("\u{e9}".repeat(100_000)));
}

/// Of every copied value is charged, empty strings too.
#[test]
fn result_copies_charge_every_value() {
    let expr = Expression::compile("map(xs, xs)").expect("compile");
    let xs: Vec<Value> = vec![Value::from(""); 1_000];
    let context = Value::object([("xs", Value::Array(xs))]);
    assert!(matches!(
        expr.evaluate(&context, EvaluationBudget::default()),
        Err(ExprError::BudgetExhausted { .. })
    ));
    let roles = vec![Value::from(""); 60_000];
    let context = actor_with("token", roles);
    assert!(canonical_bytes(&context) as u64 <= limits().slice.max_canonical_bytes);
    let (used, bound) = bound_and_use("actor.roles", &context);
    assert!(used > 60_000, "one unit per copied empty string: {used}");
    assert!(used <= bound, "metered {used}, estimated {bound}");
}

/// Of (high): zen's parser and compiler recurse once per
/// postfix, prefix, or binary operator, not only per bracket. Sources that
/// could nest too deep are rejected before zen parses them, and everything
/// the source bound lets through is parsed, compiled, and rejected by the AST
/// bound without exhausting a default 2 MiB thread stack.
#[test]
fn recursive_syntax_is_bounded_before_parsing_on_a_small_stack() {
    let handle = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let chain = format!("a{}", ".a".repeat(8_191));
            assert_eq!(chain.len(), 16_383);
            compile_rejects(&chain, codes::BOUND_DEPTH);
            compile_rejects(&format!("{}1", "-".repeat(2_000)), codes::BOUND_DEPTH);
            compile_rejects(&format!("{}true", "not ".repeat(1_000)), codes::BOUND_DEPTH);
            compile_rejects(&vec!["1"; 2_000].join(" + "), codes::BOUND_DEPTH);
            compile_rejects(&format!("a{}", "[0]".repeat(5_000)), codes::BOUND_DEPTH);
            compile_rejects(&format!("{}0..1[", "]".repeat(5_000)), codes::BOUND_DEPTH);
            compile_rejects(&format!("`'` + {}1", "-".repeat(600)), codes::BOUND_DEPTH);
            compile_rejects(
                &format!("'\\\\' + {}1", "-".repeat(600)),
                codes::BOUND_DEPTH,
            );
            compile_rejects(&format!("'\\'' + {}1", "-".repeat(600)), codes::BOUND_DEPTH);
            compile_rejects(&format!("a{}", "[0:1]".repeat(3_000)), codes::BOUND_DEPTH);
            compile_rejects(
                &format!("a{}", ".b[0](1)".repeat(1_500)),
                codes::BOUND_DEPTH,
            );
            compile_rejects(
                &format!("{}1{}", "abs(".repeat(120), ")".repeat(120)).repeat(5),
                codes::BOUND_DEPTH,
            );
            let parts = vec!["1"; 2_000].join(", ");
            assert!(UnaryTest::compile(&parts).is_err());
            assert!(norn_expr::check_unary_syntax(&parts).is_err());
            let env = env_for(SKU);
            for source in [
                format!("self{}", ".a".repeat(500)),
                format!("{}1", "-".repeat(500)),
                format!("{}true", "not ".repeat(500)),
                vec!["1"; 250].join(" + "),
                format!("{}1{}", "(".repeat(128), ")".repeat(128)),
                format!("self{}", "[0]".repeat(250)),
                format!("self{}", "[0:1]".repeat(150)),
                format!("self{}", ".a[0]".repeat(160)),
            ] {
                let expr = Expression::compile(&source).unwrap_or_else(|err| {
                    let head: String = source.chars().take(20).collect();
                    panic!("{head}...: {err}")
                });
                let found = check_expression_with(&expr, &env, &Type::Json, &limits())
                    .expect_err("over the AST depth");
                assert!(
                    found.iter().any(|d| d.code == codes::BOUND_DEPTH),
                    "{found:?}"
                );
            }
            let parts = vec!["1"; 500].join(", ");
            let test = UnaryTest::compile(&parts).expect("compile");
            let found = check_unary_with(&test, &env, &Type::Number, &limits())
                .expect_err("over the AST depth");
            assert!(
                found.iter().any(|d| d.code == codes::BOUND_DEPTH),
                "{found:?}"
            );
        })
        .expect("spawn");
    handle.join().expect("no stack overflow");
}

#[test]
fn bounded_string_precharges_and_result_copies_fit_the_static_bound() {
    let name = "FASHION / SS24 / Élite 😀 ".repeat(2_000);
    let context = Value::object([(
        "self",
        Value::object([("name", Value::from(name.as_str()))]),
    )]);
    assert!(within_slice_limits(&context));

    for source in [
        "tokens(self.name, 'alnum', 24, 8)",
        "join(tokens(self.name, 'alnum', 24, 8), '-')",
        "take(upper(join(tokens(self.name, 'alnum', 24, 8), '-')), 128)",
        "map(tokens(self.name, 'alnum', 24, 8), take(#, 3))",
    ] {
        let expr = Expression::compile(source).expect("compile");
        let bound = check_expression_with(&expr, &env_for(SKU), &Type::Json, &limits())
            .unwrap_or_else(|diagnostics| panic!("`{source}`: {diagnostics:?}"))
            .cost()
            .units();
        let used = expr
            .evaluate(&context, EvaluationBudget::new(bound))
            .unwrap_or_else(|error| panic!("`{source}` (estimate {bound}): {error}"))
            .units_used();
        assert!(
            used <= bound,
            "`{source}`: metered {used}, estimated {bound}"
        );
    }
}

#[test]
fn fuel_certificate_replay_refuses_mutated_evidence_and_authority() {
    use norn_expr::check::certify_expression;
    let env = independent_roots_environment();
    let expression = Expression::compile("len(input.body)").expect("compile");
    let profile = limits();
    let (_, certificate) =
        certify_expression(&expression, &env, &Type::Number, &profile).expect("bounded assignment");
    certificate
        .verify(&expression, &env, &Type::Number, &profile)
        .expect("replay");
    let mut forged = certificate.clone();
    forged.units -= 1;
    assert!(
        forged
            .verify(&expression, &env, &Type::Number, &profile)
            .is_err()
    );
    let mut stale = certificate.clone();
    stale.semantics = "0".repeat(64);
    assert!(
        stale
            .verify(&expression, &env, &Type::Number, &profile)
            .is_err()
    );
    let changed = Expression::compile("len(input.body) + 0").expect("compile");
    assert!(
        certificate
            .verify(&changed, &env, &Type::Number, &profile)
            .is_err()
    );
    let mut changed = profile.clone();
    changed.slice.max_canonical_bytes -= 1;
    assert!(
        certificate
            .verify(&expression, &env, &Type::Number, &changed)
            .is_err()
    );
    let mut too_small = profile;
    too_small.decide.fuel_units = certificate.units - 1;
    assert!(certify_expression(&expression, &env, &Type::Number, &too_small).is_err());
    let unknown = Expression::compile("input[ input.body ]").expect("compile");
    assert!(certify_expression(&unknown, &env, &Type::Json, &limits()).is_err());
}

#[test]
fn certified_fuel_bounds_exhaustive_small_inputs_and_detects_quadratic_mutant() {
    use norn_expr::check::certify_expression;
    let env = independent_roots_environment();
    let mut profile = limits();
    profile.slice.max_canonical_bytes = 256;
    profile.slice.max_records = 4;
    let linear = Expression::compile("count(input.items, #.ok)").expect("compile");
    let quadratic =
        Expression::compile("count(input.items, count(input.items, #.ok) > 0)").expect("compile");
    let (_, evidence) = certify_expression(&linear, &env, &Type::Number, &profile).expect("linear");
    let (_, mutant) =
        certify_expression(&quadratic, &env, &Type::Number, &profile).expect("mutant");
    assert!(mutant.units > evidence.units);
    let mut restricted = profile;
    restricted.decide.fuel_units = evidence.units;
    assert!(certify_expression(&linear, &env, &Type::Number, &restricted).is_ok());
    assert!(certify_expression(&quadratic, &env, &Type::Number, &restricted).is_err());
    for count in 0..=4 {
        for bits in 0..(1_u32 << count) {
            let items = (0..count)
                .map(|i| Value::object([("ok", Value::Bool(bits & (1 << i) != 0))]))
                .collect();
            let input = Value::object([
                ("body", Value::String(String::new())),
                ("items", Value::Array(items)),
            ]);
            for (expression, bound) in [(&linear, evidence.units), (&quadratic, mutant.units)] {
                let evaluation = expression
                    .evaluate(
                        &Value::object([("input", input.clone())]),
                        EvaluationBudget::new(bound),
                    )
                    .expect("bound covers every small input");
                assert!(evaluation.units_used() <= bound);
            }
        }
    }
}

#[test]
fn literal_table_lookup_stays_within_decide_fuel_and_bounds_runtime() {
    let env = ZenTypeEnv::input_only(
        BTreeMap::from([("uom".to_owned(), Type::text())]),
        EnvOptions::default(),
    )
    .expect("input env");
    let source = "({'Nos': 'each', 'Kg': 'kg', 'Litre': 'l', 'Box': 'each', 'Gram': 'kg', 'Ml': 'l'})[input.uom] ?? input.uom";
    let expr = Expression::compile(source).expect("compile");
    let checked = check_expression_with(&expr, &env, &Type::text(), &limits())
        .expect("bounded literal-table lookup stays within norn.limits/1 decide fuel");
    let bound = checked.cost().units();
    assert!(
        bound < limits().decide.fuel_units,
        "bound {bound} exceeded decide fuel"
    );

    for uom in [
        "Nos".to_owned(),
        "Litre".to_owned(),
        "PALLET".to_owned(),
        "x".repeat(4096),
    ] {
        let ctx = Value::object([("input", Value::object([("uom", Value::String(uom))]))]);
        let eval = expr
            .evaluate(&ctx, EvaluationBudget::new(bound))
            .expect("certified bound covers hit, miss, and long strings");
        assert!(eval.units_used() <= bound);
    }

    let rec_env = ZenTypeEnv::input_only(
        BTreeMap::from([
            ("k".to_owned(), Type::text()),
            ("s".to_owned(), Type::text()),
        ]),
        EnvOptions::default(),
    )
    .expect("record lookup env");
    let rec_expr =
        Expression::compile("({'a': {'x': input.s}})[input.k] ?? {'x': ''}").expect("compile");
    let rec_checked = check_expression_with(&rec_expr, &rec_env, &Type::Json, &limits())
        .expect("record-valued literal-table lookup checks");
    let rec_bound = rec_checked.cost().units();
    for (k, s) in [("a", "x".repeat(4096)), ("miss", "x".repeat(4096))] {
        let ctx = Value::object([(
            "input",
            Value::object([("k", Value::String(k.to_owned())), ("s", Value::String(s))]),
        )]);
        let eval = rec_expr
            .evaluate(&ctx, EvaluationBudget::new(rec_bound))
            .expect("certified bound covers record-valued table hit and miss copy-out");
        assert!(
            eval.units_used() <= rec_bound,
            "metered {}, bound {rec_bound}",
            eval.units_used()
        );
    }
}

#[test]
fn heterogeneous_literal_patches_keep_individual_copy_bounds() {
    let env = ZenTypeEnv::input_only(
        BTreeMap::from([("id".to_owned(), Type::text())]),
        EnvOptions::default(),
    )
    .expect("env");
    let source = "[{op: 'set', objectType: 'Invoice', key: input.id, property: 'paid', value: 1}, {op: 'set', objectType: 'Settlement', key: input.id, property: 'used', value: 2}, {op: 'set', objectType: 'Invoice', key: input.id, property: 'count', value: 3}, {op: 'set', objectType: 'Invoice', key: 'invoice', property: 'remaining', value: 4}, {op: 'set', objectType: 'Settlement', key: 'settlement', property: 'balance', value: 5}]";
    let expression = Expression::compile(source).expect("compile");
    let checked = check_expression_with(&expression, &env, &Type::Json, &limits())
        .expect("five patches admit without raising limits");
    for size in [0, 1, 1000, 100_000] {
        let context = Value::object([(
            "input",
            Value::object([("id", Value::String("x".repeat(size)))]),
        )]);
        let result =
            expression.evaluate_metered(&context, EvaluationBudget::new(checked.cost().units()));
        assert!(result.result.is_ok(), "{size}: {:?}", result.result);
    }
}

#[test]
fn nullable_nested_record_join_keeps_recursive_copy_bounds() {
    let env = ZenTypeEnv::input_only(
        BTreeMap::from([("id".to_owned(), Type::text())]),
        EnvOptions::default(),
    )
    .expect("env");
    let expression = Expression::compile("map([{a: {text: input.id}}, {b: 1}], #.a ?? {text: ''})")
        .expect("compile");
    let checked = check_expression_with(&expression, &env, &Type::Json, &limits()).expect("admit");
    let context = Value::object([(
        "input",
        Value::object([("id", Value::String("x".repeat(100_000)))]),
    )]);
    let result =
        expression.evaluate_metered(&context, EvaluationBudget::new(checked.cost().units()));
    assert!(result.result.is_ok(), "{:?}", result.result);
}
