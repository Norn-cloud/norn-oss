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
    Type, UnaryTest, Value, ZenTypeEnv, action_expression_root_bounds, check_expression_with,
    check_expression_with_root_bounds, check_unary_with,
};
use norn_ir::{ResourceLimitProfile, Rounding};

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
    let recs = BTreeMap::from([
        (
            "test.Slice".into(),
            BTreeMap::from([("body".into(), Type::text())]),
        ),
        (
            "test.Item".into(),
            BTreeMap::from([("ok".into(), Type::Bool)]),
        ),
    ]);
    let inputs = BTreeMap::from([
        ("body".into(), Type::text()),
        ("items".into(), Type::Record("test.Item".into()).list()),
    ]);
    ZenTypeEnv::input_only_with_records(recs, inputs, EnvOptions::default())
        .expect("input environment")
        .bind_operand("slice", Type::Record("test.Slice".into()))
        .expect("slice")
        .bind_operand("body", Type::text())
        .expect("flat alias")
}

fn independent_root_bounds() -> BTreeMap<String, RootCostBounds> {
    let l = limits();
    let input = RootCostBounds {
        max_canonical_bytes: l.envelope.max_output_bytes,
        max_records: u64::MAX,
    };
    let slice = RootCostBounds {
        max_canonical_bytes: l.slice.max_canonical_bytes,
        max_records: u64::from(l.slice.max_records),
    };
    BTreeMap::from([
        ("input".into(), input),
        ("body".into(), input),
        ("slice".into(), slice),
    ])
}

fn metered_at_bound(expression: &Expression, context: &Value, bound: u64) -> norn_expr::Evaluation {
    let source = expression.source();
    let evaluation = expression
        .evaluate(context, EvaluationBudget::new(bound))
        .unwrap_or_else(|error| panic!("`{source}` (estimate {bound}): {error}"));
    let used = evaluation.units_used();
    assert!(
        used <= bound,
        "`{source}`: metered {used}, estimated {bound}"
    );
    evaluation
}

fn root_metering(
    source: &str,
    env: &ZenTypeEnv,
    context: &Value,
    limits: &ResourceLimitProfile,
    bounds: &BTreeMap<String, RootCostBounds>,
) -> u64 {
    let expression =
        Expression::compile(source).unwrap_or_else(|error| panic!("{source}: {error}"));
    let bound = check_expression_with_root_bounds(&expression, env, &Type::Json, limits, bounds)
        .unwrap_or_else(|diagnostics| panic!("{source}: {diagnostics:?}"))
        .cost()
        .units();
    metered_at_bound(&expression, context, bound).units_used()
}

fn input_items() -> Value {
    Value::Array(vec![Value::object([("ok", Value::Bool(true))]); 2_000])
}

fn pooled_units(source: &str, env: &ZenTypeEnv) -> u64 {
    check_expression_with(
        &Expression::compile(source).expect("compile"),
        env,
        &Type::Json,
        &limits(),
    )
    .expect("pooled context")
    .cost()
    .units()
}

#[test]
fn independent_root_costs_bound_near_cap_reads_and_derived_values() {
    let (env, bounds) = (independent_roots_environment(), independent_root_bounds());
    let input = Value::object([("body", Value::from("i".repeat(32 * 1024 - 64)))]);
    let slice = Value::object([("body", Value::from("s".repeat(256 * 1024 - 64)))]);
    assert!(canonical_bytes(&input) <= 32 * 1024 && canonical_bytes(&slice) <= 256 * 1024);
    let ctx = Value::object([("input", input), ("slice", slice)]);
    for src in [
        "len(input.body) + len(slice.body)",
        "input.body + slice.body",
        "{a: input, b: slice}",
        "true ? input.body : slice.body",
        "map([1, 2], input.body + slice.body)",
    ] {
        let used = root_metering(src, &env, &ctx, &roomy_limits(), &bounds);
        if src == "len(input.body) + len(slice.body)" {
            assert!(
                used > pooled_units(src, &env),
                "independent roots must add their bytes"
            );
        }
    }
}

#[test]
fn input_record_lists_use_their_byte_cap_in_closures_and_result_copies() {
    let (env, bounds) = (independent_roots_environment(), independent_root_bounds());
    let input = Value::object([("items", input_items())]);
    assert!(canonical_bytes(&input) <= 32 * 1024);
    let ctx = Value::object([("input", input)]);
    for src in [
        "count(input.items, #.ok)",
        "map(input.items, #.ok)",
        "filter(input.items, #.ok)",
    ] {
        let used = root_metering(src, &env, &ctx, &limits(), &bounds);
        if src == "count(input.items, #.ok)" {
            assert!(
                used > pooled_units(src, &env),
                "input allows more than 1,000 records"
            );
        }
    }
}

#[test]
fn record_list_bounds_remain_sound_after_a_conditional_loses_root_provenance() {
    let recs = BTreeMap::from([
        (
            "test.Item".into(),
            BTreeMap::from([("ok".into(), Type::Bool)]),
        ),
        (
            "test.Group".into(),
            BTreeMap::from([("items".into(), Type::Record("test.Item".into()).list())]),
        ),
    ]);
    let gty = Type::Record("test.Group".into());
    let env = ZenTypeEnv::input_only_with_records(
        recs,
        BTreeMap::from([("group".into(), gty.clone()), ("other".into(), gty)]),
        EnvOptions::default(),
    )
    .expect("env");
    let input = Value::object([
        ("group", Value::object([("items", input_items())])),
        ("other", Value::object([("items", Value::Array(vec![]))])),
    ]);
    assert!(canonical_bytes(&input) <= 32 * 1024);
    root_metering(
        "count((true ? input.group : input.other).items, #.ok)",
        &env,
        &Value::object([("input", input)]),
        &roomy_limits(),
        &independent_root_bounds(),
    );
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
    for (frac, want) in [
        ("", ""),
        (".123", ".123"),
        (".123456", ".123456"),
        (".123456789", ".123456789"),
        (".123000000", ".123"),
    ] {
        let src = format!("timestamp('2026-01-01T00:00:00{frac}Z')");
        assert_eq!(
            evaluate_at_estimate(&src, &ctx).0.value(),
            &Value::from(format!("2026-01-01T00:00:00{want}Z")),
            "{src}"
        );
    }
    for (frac, secs) in [(".125", 2), (".999", 1)] {
        let src = format!("add_seconds(timestamp('2026-01-01T00:00:00{frac}Z'), {secs})");
        assert_eq!(
            evaluate_at_estimate(&src, &ctx).0.value(),
            &Value::from(format!("2026-01-01T00:00:0{secs}{frac}Z")),
            "{src}"
        );
    }
}

#[test]
fn estimate_bounds_max_size_slice_strings() {
    let name = "\u{130}".repeat(120_000);
    let self_obj = Value::object([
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
    ]);
    let ctx = Value::object([("self", self_obj)]);
    assert!(within_slice_limits(&ctx));
    for src in [
        "self.name == self.name",
        "len(lower(self.name))",
        "len(split(self.name, '')) - 2",
        "contains(lower(self.name), self.sku_code)",
        "lower(self.name)",
    ] {
        let (used, _) = bound_and_use(src, &ctx);
        assert!(used > 200_000, "`{src}` should read the long name: {used}");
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
    let actor = Value::object([
        ("actorKind", Value::from("user")),
        ("subjectId", Value::from("u")),
        ("agentSessionId", Value::Null),
        ("capability", Value::from("c")),
        ("roles", Value::Array(roles)),
        ("authMethod", Value::from(auth_method)),
        ("scope", scope),
    ]);
    Value::object([("actor", actor)])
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
    let (evaluation, bound) = evaluate_at_estimate(source, context);
    (evaluation.units_used(), bound)
}

#[test]
fn evaluator_inputs_are_nfc_normalized_so_canonical_bytes_bound_them() {
    let decomposed = "e\u{301}".repeat(100_000);
    let ctx = actor_with(&decomposed, Vec::new());
    let canonical = canonical_bytes(&ctx);
    assert!(canonical as u64 <= limits().slice.max_canonical_bytes && decomposed.len() > canonical);
    let (used, bound) = bound_and_use("actor.authMethod == actor.authMethod", &ctx);
    assert!(
        used <= bound && used > 400_000,
        "metered {used}, bound {bound}"
    );
    let val = Expression::compile("actor.authMethod")
        .expect("c")
        .evaluate(&ctx, EvaluationBudget::default())
        .expect("e")
        .into_value();
    assert_eq!(val, Value::from("\u{e9}".repeat(100_000)));
}

#[test]
fn result_copies_charge_every_value() {
    let expr = Expression::compile("map(xs, xs)").expect("compile");
    let ctx = Value::object([("xs", Value::Array(vec![Value::from(""); 1_000]))]);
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
}

#[test]
fn recursive_syntax_is_bounded_before_parsing_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let env = env_for(SKU);
            let chain = format!("a{}", ".a".repeat(8_191));
            assert_eq!(chain.len(), 16_383);
            for src in [
                chain,
                format!("{}1", "-".repeat(2_000)),
                format!("{}true", "not ".repeat(1_000)),
                vec!["1"; 2_000].join(" + "),
                format!("a{}", "[0]".repeat(5_000)),
                format!("{}0..1[", "]".repeat(5_000)),
                format!("`'` + {}1", "-".repeat(4_200)),
                format!("'\\\\' + {}1", "-".repeat(4_200)),
                format!("'\\'' + {}1", "-".repeat(4_200)),
                format!("a{}", "[0:1]".repeat(3_000)),
                format!("a{}", ".b[0](1)".repeat(1_500)),
                format!("{}1{}", "abs(".repeat(130), ")".repeat(130)),
                format!("{}1{}", "abs(".repeat(120), ")".repeat(120)).repeat(20),
                format!("self{}", ".a".repeat(500)),
                format!("{}1", "-".repeat(500)),
                format!("{}true", "not ".repeat(500)),
                vec!["1"; 250].join(" + "),
                format!("{}1{}", "(".repeat(128), ")".repeat(128)),
                format!("self{}", "[0]".repeat(250)),
                format!("self{}", "[0:1]".repeat(150)),
                format!("self{}", ".a[0]".repeat(160)),
            ] {
                if let Ok(expr) = Expression::compile(&src) {
                    let found = check_expression_with(&expr, &env, &Type::Json, &limits())
                        .expect_err("depth");
                    assert!(
                        found.iter().any(|d| d.code == codes::BOUND_DEPTH),
                        "{found:?}"
                    );
                } else {
                    compile_rejects(&src, codes::BOUND_DEPTH);
                }
            }
            for count in [2_000_usize, 500] {
                let parts = vec!["1"; count].join(", ");
                assert!(norn_expr::check_unary_syntax(&parts).is_err());
                if let Ok(test) = UnaryTest::compile(&parts) {
                    let found =
                        check_unary_with(&test, &env, &Type::Number, &limits()).expect_err("depth");
                    assert!(
                        found.iter().any(|d| d.code == codes::BOUND_DEPTH),
                        "{found:?}"
                    );
                }
            }
        })
        .expect("spawn")
        .join()
        .expect("no stack overflow");
}

#[test]
fn bounded_string_precharges_and_result_copies_fit_the_static_bound() {
    let name = "FASHION / SS24 / Élite 😀 ".repeat(2_000);
    let ctx = Value::object([(
        "self",
        Value::object([("name", Value::from(name.as_str()))]),
    )]);
    assert!(within_slice_limits(&ctx));
    for src in [
        "tokens(self.name, 'alnum', 24, 8)",
        "join(tokens(self.name, 'alnum', 24, 8), '-')",
        "take(upper(join(tokens(self.name, 'alnum', 24, 8), '-')), 128)",
        "map(tokens(self.name, 'alnum', 24, 8), take(#, 3))",
    ] {
        evaluate_at_estimate(src, &ctx);
    }
}

#[test]
fn fuel_certificate_replay_refuses_mutated_evidence_and_authority() {
    use norn_expr::check::certify_expression;
    let (env, expr, profile) = (
        independent_roots_environment(),
        Expression::compile("len(input.body)").expect("c"),
        limits(),
    );
    let (_, cert) = certify_expression(&expr, &env, &Type::Number, &profile).expect("bounded");
    cert.verify(&expr, &env, &Type::Number, &profile)
        .expect("replay");
    let (mut forged, mut stale, mut changed_p) = (cert.clone(), cert.clone(), profile.clone());
    forged.units -= 1;
    stale.semantics = "0".repeat(64);
    changed_p.slice.max_canonical_bytes -= 1;
    let changed = Expression::compile("len(input.body) + 0").expect("c");
    for (label, ev, cand, lim) in [
        ("units", &forged, &expr, &profile),
        ("semantics", &stale, &expr, &profile),
        ("expression", &cert, &changed, &profile),
        ("slice limits", &cert, &expr, &changed_p),
    ] {
        assert!(
            ev.verify(cand, &env, &Type::Number, lim).is_err(),
            "{label}"
        );
    }
    let mut small = profile;
    small.decide.fuel_units = cert.units - 1;
    assert!(certify_expression(&expr, &env, &Type::Number, &small).is_err());
    assert!(
        certify_expression(
            &Expression::compile("input[ input.body ]").expect("c"),
            &env,
            &Type::Json,
            &limits()
        )
        .is_err()
    );
}

#[test]
fn certified_fuel_bounds_exhaustive_small_inputs_and_detects_quadratic_mutant() {
    use norn_expr::check::certify_expression;
    let (env, mut profile) = (independent_roots_environment(), limits());
    (profile.slice.max_canonical_bytes, profile.slice.max_records) = (256, 4);
    let lin = Expression::compile("count(input.items, #.ok)").expect("c");
    let quad = Expression::compile("count(input.items, count(input.items, #.ok) > 0)").expect("c");
    let (_, ev) = certify_expression(&lin, &env, &Type::Number, &profile).expect("lin");
    let (_, mut_ev) = certify_expression(&quad, &env, &Type::Number, &profile).expect("quad");
    assert!(mut_ev.units > ev.units);
    let mut restricted = profile;
    restricted.decide.fuel_units = ev.units;
    assert!(
        certify_expression(&lin, &env, &Type::Number, &restricted).is_ok()
            && certify_expression(&quad, &env, &Type::Number, &restricted).is_err()
    );
    for count in 0..=4 {
        for bits in 0..(1_u32 << count) {
            let items = (0..count)
                .map(|i| Value::object([("ok", Value::Bool(bits & (1 << i) != 0))]))
                .collect();
            let input = Value::object([
                ("body", Value::String(String::new())),
                ("items", Value::Array(items)),
            ]);
            for (e, b) in [(&lin, ev.units), (&quad, mut_ev.units)] {
                metered_at_bound(e, &Value::object([("input", input.clone())]), b);
            }
        }
    }
}

fn text_env(names: &[&str]) -> ZenTypeEnv {
    let fields = names
        .iter()
        .map(|n| ((*n).to_owned(), Type::text()))
        .collect();
    ZenTypeEnv::input_only(fields, EnvOptions::default()).expect("env")
}

#[test]
fn literal_table_lookup_stays_within_decide_fuel_and_bounds_runtime() {
    let (env, src) = (
        text_env(&["uom"]),
        "({'Nos': 'each', 'Kg': 'kg', 'Litre': 'l', 'Box': 'each', 'Gram': 'kg', 'Ml': 'l'})[input.uom] ?? input.uom",
    );
    let expr = Expression::compile(src).expect("c");
    let bound = check_expression_with(&expr, &env, &Type::text(), &limits())
        .expect("ok")
        .cost()
        .units();
    assert!(
        bound < limits().decide.fuel_units,
        "bound {bound} exceeded decide fuel"
    );
    for uom in [
        "Nos".into(),
        "Litre".into(),
        "PALLET".into(),
        "x".repeat(4096),
    ] {
        metered_at_bound(
            &expr,
            &Value::object([("input", Value::object([("uom", Value::String(uom))]))]),
            bound,
        );
    }
    let rec_expr = Expression::compile("({'a': {'x': input.s}})[input.k] ?? {'x': ''}").expect("c");
    let rec_bound =
        check_expression_with(&rec_expr, &text_env(&["k", "s"]), &Type::Json, &limits())
            .expect("ok")
            .cost()
            .units();
    for (k, s) in [("a", "x".repeat(4096)), ("miss", "x".repeat(4096))] {
        let ctx = Value::object([(
            "input",
            Value::object([("k", Value::from(k)), ("s", Value::String(s))]),
        )]);
        metered_at_bound(&rec_expr, &ctx, rec_bound);
    }
}

#[test]
fn heterogeneous_literal_patches_keep_individual_copy_bounds() {
    let expr = Expression::compile("[{op: 'set', objectType: 'Invoice', key: input.id, property: 'paid', value: 1}, {op: 'set', objectType: 'Settlement', key: input.id, property: 'used', value: 2}, {op: 'set', objectType: 'Invoice', key: input.id, property: 'count', value: 3}, {op: 'set', objectType: 'Invoice', key: 'invoice', property: 'remaining', value: 4}, {op: 'set', objectType: 'Settlement', key: 'settlement', property: 'balance', value: 5}]").expect("c");
    let units = check_expression_with(&expr, &text_env(&["id"]), &Type::Json, &limits())
        .expect("ok")
        .cost()
        .units();
    for size in [0, 1, 1000, 100_000] {
        let ctx = Value::object([(
            "input",
            Value::object([("id", Value::String("x".repeat(size)))]),
        )]);
        assert!(
            expr.evaluate_metered(&ctx, EvaluationBudget::new(units))
                .result
                .is_ok(),
            "{size}"
        );
    }
}

#[test]
fn nullable_nested_record_join_keeps_recursive_copy_bounds() {
    let expr =
        Expression::compile("map([{a: {text: input.id}}, {b: 1}], #.a ?? {text: ''})").expect("c");
    let units = check_expression_with(&expr, &text_env(&["id"]), &Type::Json, &limits())
        .expect("ok")
        .cost()
        .units();
    let ctx = Value::object([(
        "input",
        Value::object([("id", Value::String("x".repeat(100_000)))]),
    )]);
    assert!(
        expr.evaluate_metered(&ctx, EvaluationBudget::new(units))
            .result
            .is_ok()
    );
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
    let brackets: Vec<String> = (0_u32..40).map(|i| {
        let (lo, hi) = (i * 1000, (i + 1) * 1000);
        format!("((input.taxable > {lo}) ? (((input.taxable < {hi}) ? input.taxable : {hi}) - {lo}) : 0)")
    }).collect();
    let source = format!("({}) == input.expected", brackets.join(" + "));
    assert!(source.bytes().filter(|b| b"().+-?:<>=".contains(b)).count() > 512);
    let expr = Expression::compile(&source).expect("c");
    let units = check_expression_with(&expr, &env, &Type::Bool, &limits())
        .expect("ok")
        .cost()
        .units();
    for (taxable, expected, holds) in [
        (0, 0, true),
        (5_500, 5_500, true),
        (50_000, 40_000, true),
        (5_500, 5_000, false),
    ] {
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
    for bad in [
        format!("{}1{}", "(".repeat(130), ")".repeat(130)),
        format!("{}1", "-".repeat(130)),
        format!("input{}", ".taxable".repeat(130)),
    ] {
        compile_rejects(&bad, codes::BOUND_DEPTH);
    }
}

fn dec4() -> Type {
    let rounding = Rounding::Refuse;
    Type::Decimal {
        scale: 4,
        unit: None,
        currency_source: None,
        per_unit: None,
        rounding,
    }
}

fn exact_env(n: usize) -> ZenTypeEnv {
    let bal = BTreeMap::from([("code".into(), Type::text()), ("rem".into(), dec4())]);
    let sl = BTreeMap::from([("bal".into(), Type::Record("test.Bal".into()))]);
    let mut inp: BTreeMap<String, Type> = (0..n).map(|i| (format!("f{i}"), Type::text())).collect();
    inp.insert("leave_days_delta".into(), dec4());
    let recs = BTreeMap::from([("test.Bal".into(), bal), ("test.Sl".into(), sl)]);
    ZenTypeEnv::input_only_with_records(recs, inp, EnvOptions::default())
        .expect("env")
        .bind_operand("slice", Type::Record("test.Sl".into()))
        .expect("slice")
}

fn exact_parts(count: usize) -> Vec<String> {
    let mut parts = vec!["input.f0 == 'v0'".into(), "input.f0 != 'x1'".into()];
    parts.extend(["input.f0 != 'x2'".into(), "input.f0 != 'x3'".into()]);
    parts.extend((1..=(count - 6)).map(|i| format!("input.f{i} == 'v{i}'")));
    parts.extend([
        "input.f0 == slice.bal.code".into(),
        "input.leave_days_delta < 0".into(),
    ]);
    parts
}

fn exact_ctx(n: usize, f0: &str, rest: &[bool], code: &str, delta: &str) -> Value {
    let d = Value::Number(delta.parse().expect("dec"));
    let mut inp = BTreeMap::from([
        ("f0".into(), Value::from(f0)),
        ("leave_days_delta".into(), d),
    ]);
    for i in 1..n {
        let ok = rest.get(i - 1).copied().unwrap_or(true);
        inp.insert(
            format!("f{i}"),
            Value::from(if ok { format!("v{i}") } else { "miss".into() }),
        );
    }
    let rem = Value::Number("10.0000".parse().expect("dec"));
    let bal = Value::object([("code", Value::from(code)), ("rem", rem)]);
    Value::object([
        ("input", Value::Object(inp)),
        ("slice", Value::object([("bal", bal)])),
    ])
}

#[test]
fn fifteen_and_thirty_three_conjunct_exact_preconditions_need_tight_root_bounds() {
    let (lim, bud) = (limits(), EvaluationBudget::decide(&limits()));
    let sb = lim.slice.max_canonical_bytes;
    let wide = BTreeMap::from([
        (
            "input".into(),
            RootCostBounds {
                max_canonical_bytes: sb,
                max_records: u64::MAX,
            },
        ),
        (
            "slice".into(),
            RootCostBounds {
                max_canonical_bytes: sb,
                max_records: u64::from(lim.slice.max_records),
            },
        ),
    ]);
    for count in [15_usize, 33_usize] {
        let nf = count - 5;
        let (env, src) = (exact_env(nf), exact_parts(count).join(" and "));
        let (bounds, expr) = (
            action_expression_root_bounds(&env, &lim),
            Expression::compile(&src).expect("c"),
        );
        assert!(
            expr.check_typed_with_bounds(&env, &Type::Bool, &lim, &bounds)
                .expect("ok")
                .uses_exact_arithmetic()
        );
        assert!(
            expr.check_typed(&env, &Type::Bool)
                .expect_err("unb")
                .iter()
                .any(|d| d.code == codes::COST_EXCEEDS_BUDGET)
        );
        assert!(
            expr.check_typed_with_bounds(&env, &Type::Bool, &lim, &wide)
                .is_err()
        );
        let (ok, bad) = (
            exact_ctx(nf, "v0", &[], "v0", "-1.2500"),
            exact_ctx(nf, "v0", &[], "v0", "0.5000"),
        );
        let unb = expr.evaluate_admitted_metered(&ok, bud, &env, &Type::Bool);
        assert!(matches!(unb.result, Err(ExprError::Compile { .. })) && unb.units_used == 0);
        for (ctx, want) in [(&ok, true), (&bad, false)] {
            let r = expr.evaluate_admitted_metered_with_bounds(
                ctx,
                bud,
                &env,
                &Type::Bool,
                &lim,
                &bounds,
            );
            assert_eq!(r.result.expect("ev").value(), &Value::Bool(want));
        }
        let prep = expr.prepare_admitted_with_bounds(&env, &Type::Bool, &lim, &bounds);
        assert!(
            prep.expected() == &Type::Bool
                && !prep.limits_bounds_sha256().is_empty()
                && !prep.env_sha256().is_empty()
        );
        let evp = |e: &ZenTypeEnv, t: &Type, b: &BTreeMap<String, RootCostBounds>| {
            expr.evaluate_prepared_with_bounds(&prep, &ok, bud, e, t, (&lim, b))
                .result
        };
        assert_eq!(
            evp(&env, &Type::Bool, &bounds).expect("p").value(),
            &Value::Bool(true)
        );
        let other = exact_env(nf + 1);
        for res in [
            evp(&env, &Type::Bool, &wide),
            evp(&other, &Type::Bool, &bounds),
            evp(&env, &Type::Json, &bounds),
        ] {
            assert!(matches!(res, Err(ExprError::Compile { .. })));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn conjunction_invariance_holds_under_bounded_root_bounds() {
    use norn_testkit::proptest::{prelude::*, test_runner::Config};
    let (lim, bud, env) = (limits(), EvaluationBudget::decide(&limits()), exact_env(10));
    let (bounds, parts) = (action_expression_root_bounds(&env, &lim), exact_parts(15));
    let conj = Expression::compile(&parts.join(" and ")).expect("c");
    let cprep = conj.prepare_admitted_with_bounds(&env, &Type::Bool, &lim, &bounds);
    let singles: Vec<_> = parts
        .iter()
        .map(|s| {
            let e = Expression::compile(s).expect("s");
            let p = e.prepare_admitted_with_bounds(&env, &Type::Bool, &lim, &bounds);
            (e, p)
        })
        .collect();
    let strat = (
        prop::sample::select(vec!["v0", "x1", "x2", "other"]),
        prop::collection::vec(any::<bool>(), 9..=9),
        prop::sample::select(vec!["v0", "other"]),
        -50_000_i64..=50_000_i64,
    );
    norn_testkit::proptest::test_runner::TestRunner::new(Config::with_cases(64))
        .run(&strat, |(f0, rest, code, d)| {
            let m = d.unsigned_abs();
            let delta = format!(
                "{}{}.{:04}",
                if d < 0 { "-" } else { "" },
                m / 10_000,
                m % 10_000
            );
            let ctx = exact_ctx(10, f0, &rest, code, &delta);
            let ev = |e: &Expression, p: &norn_expr::PreparedAdmission| {
                e.evaluate_prepared_with_bounds(p, &ctx, bud, &env, &Type::Bool, (&lim, &bounds))
                    .result
                    .expect("ev")
            };
            let all = singles
                .iter()
                .all(|(e, p)| ev(e, p).value() == &Value::Bool(true));
            let out = ev(&conj, &cprep);
            prop_assert_eq!(out.value(), &Value::Bool(all));
            Ok(())
        })
        .expect("conjunction invariance");
}
