#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::needless_pass_by_value,
    clippy::panic,
    clippy::string_slice,
    clippy::too_many_lines,
    missing_docs,
    reason = "integration-test crate"
)]

//! `ViewIR` v1 typed transforms: admission laws and the exact interpreter
//! (VIEW-TYPE-1 … VIEW-ENGINE-1, docs/spec/core/03-query-compute.md).

use std::collections::{BTreeMap, BTreeSet};

use crate::ir_fixture as ir;
use norn_checker::Diagnostic;
use norn_checker::transform::eval::{EvalError, InputRow, TransformInput, evaluate};
use norn_checker::transform::{Materialization, TransformPlan, admit, codes};
use norn_ir::metric::TimeGrain;
use norn_ir::{ArtifactEnvelope, Decimal, RuntimeValue};
use proptest::prelude::*;
use serde_json::{Value, json};

const TYPES: [(&str, &str); 4] = [
    ("customer", "shop.Customer"),
    ("tag", "shop.Tag"),
    ("order", "shop.Order"),
    ("lead", "shop.Lead"),
];

fn j(raw: &str) -> Value {
    serde_json::from_str(raw).expect(raw)
}

fn artifact(id: &str, kind: &str, dependencies: Value, payload: Value) -> Value {
    ir::Envelope::draft(id, kind, "shop", id, "0.1.0")
        .scoped(ir::demo_scope())
        .authored(None)
        .depending_on(dependencies)
        .payload(payload)
}

fn entity(name: &str, mut object_type: Value) -> Value {
    object_type["name"] = json!(name);
    artifact(name, "entity", json!([]), ir::entity(object_type))
}

fn money() -> Value {
    j(
        r#"{"kind":"decimal","scale":2,"additivity":{"kind":"additive"},"currencySource":{"property":"currency"}}"#,
    )
}

fn ontology() -> Vec<Value> {
    vec![
        entity(
            "shop.Customer",
            j(
                r#"{"properties":[{"id":"email","type":{"kind":"text"}},{"id":"region","type":{"kind":"text"}},{"id":"credit","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}],"identity":[{"name":"email","properties":["email"],"rule":{"normalize":[{"property":"email","steps":["trim","lowercase"]}]}}]}"#,
            ),
        ),
        entity(
            "shop.Tag",
            j(r#"{"properties":[{"id":"label","type":{"kind":"text"}}]}"#),
        ),
        entity(
            "shop.Order",
            j(
                r#"{"properties":[{"id":"placed_at","type":{"kind":"timestamp","timezone":"utc"}},{"id":"currency","type":{"kind":"enum","values":[{"value":"EGP"},{"value":"USD"}]}},{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"},"currencySource":{"property":"currency"}}},{"id":"flat","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}},{"id":"balance","type":{"kind":"decimal","scale":2,"additivity":{"kind":"semi_additive"}}},{"id":"rate","type":{"kind":"decimal","scale":4}},{"id":"note","constraints":{"nullable":true},"type":{"kind":"text"}}],"links":[{"id":"customer","target":"shop.Customer","cardinality":{"to":"one","from":"many","required":true}},{"id":"tags","target":"shop.Tag","cardinality":{"to":"many","from":"many"}}]}"#,
            ),
        ),
        entity(
            "shop.Lead",
            j(
                r#"{"properties":[{"id":"email","type":{"kind":"text"}},{"id":"source","type":{"kind":"text"}},{"id":"score","type":{"kind":"integer"}}]}"#,
            ),
        ),
    ]
}

fn view(nodes: Value, output: &str) -> Value {
    let deps: Vec<_> = TYPES
        .iter()
        .map(|(_, id)| json!({"artifactId":id,"kind":"entity","version":"0.1.0","required":true}))
        .collect();
    let inputs: Vec<_> = TYPES
        .iter()
        .map(|(alias, id)| json!({"artifactId":id,"kind":"entity","version":"0.1.0","alias":alias}))
        .collect();
    artifact(
        "shop.view",
        "derived",
        json!(deps),
        json!({"viewVersion":"0.1","viewId":"shop.view","inputs":inputs,"calc":{"kind":"relational","nodes":nodes,"output":output},"outputSchema":{},"maintenance":"recompute_on_read"}),
    )
}

fn envelopes(docs: Vec<Value>) -> Vec<ArtifactEnvelope> {
    docs.into_iter()
        .map(|v| serde_json::from_value(v).expect("artifact"))
        .collect()
}

fn findings_of(pool: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    crate::checker_fixture::check_set(pool, &[])
}

fn findings(nodes: Value, output: &str) -> Vec<Diagnostic> {
    let mut docs = ontology();
    docs.push(view(nodes, output));
    findings_of(&envelopes(docs))
}

fn admit_pool(pool: &[ArtifactEnvelope]) -> TransformPlan {
    let found = findings_of(pool);
    assert_eq!(found, [], "{found:#?}");
    admit(pool.last().expect("view"), pool, &BTreeSet::new()).expect("admitted")
}

fn admitted(nodes: Value, output: &str) -> TransformPlan {
    let mut docs = ontology();
    docs.push(view(nodes, output));
    admit_pool(&envelopes(docs))
}

#[track_caller]
fn refuses(nodes: Value, output: &str, code: &str) {
    let found = findings(nodes, output);
    assert!(
        found.iter().any(|f| f.code == code),
        "expected {code}, found {found:#?}"
    );
}

#[track_caller]
fn admits(nodes: Value, output: &str) {
    let found = findings(nodes, output);
    assert_eq!(found, [], "{found:#?}");
}

pub(super) fn num(text: &str) -> RuntimeValue {
    RuntimeValue::Number(Decimal::parse(text).expect("decimal"))
}

pub(super) fn s(text: &str) -> RuntimeValue {
    RuntimeValue::String(text.to_owned())
}

pub(super) fn row(id: &str, values: &[(&str, RuntimeValue)]) -> InputRow {
    InputRow {
        id: id.to_owned(),
        version: 1,
        values: values
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
    }
}

fn order(id: &str, placed_at: &str, currency: &str, amount: &str) -> InputRow {
    row(
        id,
        &[
            ("placed_at", s(placed_at)),
            ("currency", s(currency)),
            ("amount", num(amount)),
            ("flat", num(amount)),
            ("balance", num("0")),
            ("rate", num("1")),
        ],
    )
}

fn input_of(rows: Vec<(&str, Vec<InputRow>)>) -> TransformInput {
    TransformInput {
        rows: rows.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        links: BTreeMap::new(),
    }
}

fn with(extra: Value) -> Value {
    let mut nodes = extra.as_object().expect("nodes").clone();
    let mut read = BTreeSet::new();
    for node in nodes.values() {
        for m in ["input", "left", "right"] {
            if let Some(Value::String(id)) = node.get(m) {
                read.insert(id.clone());
            }
        }
        if let Some(Value::Array(ids)) = node.get("inputs") {
            read.extend(ids.iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }
    for (alias, _) in TYPES {
        if read.contains(alias) && !nodes.contains_key(alias) {
            nodes.insert(alias.to_owned(), json!({"op": "scan", "input": alias}));
        }
    }
    Value::Object(nodes)
}

#[test]
fn link_and_key_joins_are_the_only_joins() {
    let plan = admitted(
        with(j(
            r#"{"j":{"op":"join","left":"order","right":"customer","on":{"link":{"column":"id","link":"customer"}},"kind":"inner","prefix":"customer_"}}"#,
        )),
        "j",
    );
    assert_eq!(plan.output_schema().grain, ["id"]);
    assert!(plan.output_schema().column("customer_email").is_some());
    assert_eq!(
        plan.links,
        BTreeSet::from([("order".to_owned(), "customer".to_owned())])
    );

    let plan = admitted(
        with(j(
            r#"{"j":{"op":"join","left":"lead","right":"customer","on":{"key":{"left":["email"],"right":"email"}},"kind":"left","prefix":"c_"}}"#,
        )),
        "j",
    );
    let input = input_of(vec![
        (
            "lead",
            vec![
                row(
                    "l1",
                    &[
                        ("email", s("  Ada@Example.COM ")),
                        ("source", s("csv")),
                        ("score", num("3")),
                    ],
                ),
                row(
                    "l2",
                    &[
                        ("email", s("nobody@example.com")),
                        ("source", s("csv")),
                        ("score", num("1")),
                    ],
                ),
            ],
        ),
        (
            "customer",
            vec![row(
                "c1",
                &[
                    ("email", s("ada@example.com")),
                    ("region", s("north")),
                    ("credit", num("10.00")),
                ],
            )],
        ),
    ]);
    let out = evaluate(&plan, &input).expect("evaluated");
    assert_eq!(out.rows.len(), 2);
    assert_eq!(out.rows[0].values["c_id"], s("c1"));
    assert_eq!(out.rows[0].members.len(), 2);
    assert_eq!(out.rows[1].values["c_id"], RuntimeValue::Null);

    let link_on = |c, l| json!({"link": {"column": c, "link": l}});
    let key_on = |l, r| json!({"key": {"left": [l], "right": r}});
    let join =
        |l, r, on, p| json!({"op":"join","left":l,"right":r,"on":on,"kind":"inner","prefix":p});
    for (l, r, on, p, code) in [
        (
            "order",
            "customer",
            link_on("id", "owner"),
            "c_",
            codes::JOIN_UNDECLARED,
        ),
        (
            "order",
            "tag",
            link_on("id", "customer"),
            "c_",
            codes::JOIN_UNDECLARED,
        ),
        (
            "lead",
            "customer",
            key_on("email", "phone"),
            "c_",
            codes::JOIN_UNDECLARED,
        ),
        (
            "lead",
            "customer",
            key_on("score", "email"),
            "c_",
            codes::TYPE_MISMATCH,
        ),
        (
            "lead",
            "customer",
            link_on("email", "customer"),
            "c_",
            codes::JOIN_UNDECLARED,
        ),
        (
            "order",
            "customer",
            link_on("id", "customer"),
            "",
            codes::INVALID_PLAN,
        ),
    ] {
        refuses(with(json!({"j": join(l, r, on, p)})), "j", code);
    }
    refuses(
        with(
            json!({"by": j(r#"{"op":"aggregate","input":"customer","groupBy":[{"column":"region"}],"measures":[{"name":"n","fn":"count"}]}"#), "j": join("order", "by", link_on("id", "customer"), "c_")}),
        ),
        "j",
        codes::JOIN_UNDECLARED,
    );
}

#[test]
fn fanned_sums_refuse_and_aggregating_first_counts_once() {
    refuses(
        with(j(
            r#"{"j":{"op":"join","left":"order","right":"tag","on":{"link":{"column":"id","link":"tags"}},"kind":"inner","prefix":"tag_"},"a":{"op":"aggregate","input":"j","groupBy":[{"column":"tag_label"}],"measures":[{"name":"total","fn":"sum","column":"flat"}]}}"#,
        )),
        "a",
        codes::AMBIGUOUS_GRAIN,
    );
    refuses(
        with(j(
            r#"{"j":{"op":"join","left":"order","right":"customer","on":{"link":{"column":"id","link":"customer"}},"kind":"inner","prefix":"c_"},"a":{"op":"aggregate","input":"j","groupBy":[],"measures":[{"name":"credit","fn":"sum","column":"c_credit"}]}}"#,
        )),
        "a",
        codes::AMBIGUOUS_GRAIN,
    );
    admits(
        with(j(
            r#"{"j":{"op":"join","left":"order","right":"customer","on":{"link":{"column":"id","link":"customer"}},"kind":"inner","prefix":"c_"},"d":{"op":"dedupe","input":"j","key":["c_id"],"orderBy":[{"column":"id","direction":"asc"}],"keep":"first"},"a":{"op":"aggregate","input":"d","groupBy":[],"measures":[{"name":"credit","fn":"sum","column":"c_credit"}]}}"#,
        )),
        "a",
    );
    let mut input = input_of(vec![
        (
            "order",
            vec![order("o1", "2026-11-02T10:00:00Z", "EGP", "80.00")],
        ),
        (
            "tag",
            vec![
                row("t1", &[("label", s("gold"))]),
                row("t2", &[("label", s("gift"))]),
            ],
        ),
    ]);
    input.links.insert(
        ("order".to_owned(), "tags".to_owned()),
        BTreeMap::from([("o1".to_owned(), vec!["t1".to_owned(), "t2".to_owned()])]),
    );
    let total = admitted(
        with(j(
            r#"{"t":{"op":"aggregate","input":"order","groupBy":[],"measures":[{"name":"total","fn":"sum","column":"flat"}]}}"#,
        )),
        "t",
    );
    assert_eq!(
        evaluate(&total, &input).expect("eval").rows[0].values["total"],
        num("80")
    );
    let joined = admitted(
        with(j(
            r#"{"j":{"op":"join","left":"order","right":"tag","on":{"link":{"column":"id","link":"tags"}},"kind":"inner","prefix":"tag_"},"n":{"op":"aggregate","input":"j","groupBy":[],"measures":[{"name":"pairs","fn":"count"}]}}"#,
        )),
        "n",
    );
    let out = evaluate(&joined, &input).expect("eval");
    assert_eq!(out.rows[0].values["pairs"], num("2"));
    assert_eq!(out.rows[0].members.len(), 3);
}

#[test]
fn aggregates_follow_the_metric_additivity_law() {
    let sum = |col: &str, group: Value| {
        with(
            json!({"a":{"op":"aggregate","input":"order","groupBy":group,"measures":[{"name":"m","fn":"sum","column":col}]}}),
        )
    };
    for (col, code) in [
        ("balance", "question.validation.snapshot_aggregation"),
        ("rate", "metric.validation.undeclared_additivity"),
        ("note", codes::TYPE_MISMATCH),
        ("amount", "metric.validation.mixed_currency"),
    ] {
        refuses(sum(col, json!([])), "a", code);
    }
    admits(sum("amount", json!([{"column": "currency"}])), "a");
    let mut max = sum("rate", json!([]));
    max["a"]["measures"][0]["fn"] = json!("max");
    refuses(max, "a", "metric.validation.undeclared_additivity");
    refuses(
        with(j(
            r#"{"p":{"op":"project","input":"order","columns":[{"name":"id","expression":"input.id"},{"name":"doubled","expression":"input.flat + input.flat"}]},"a":{"op":"aggregate","input":"p","groupBy":[],"measures":[{"name":"m","fn":"sum","column":"doubled"}]}}"#,
        )),
        "a",
        "metric.validation.undeclared_additivity",
    );
    let plan = admitted(
        with(j(
            r#"{"a":{"op":"aggregate","input":"order","groupBy":[{"column":"currency"},{"column":"placed_at","grain":"month"}],"measures":[{"name":"total","fn":"sum","column":"amount"},{"name":"orders","fn":"count"},{"name":"latest","fn":"max","column":"placed_at"}]}}"#,
        )),
        "a",
    );
    let input = input_of(vec![(
        "order",
        vec![
            order("o1", "2026-10-31T23:30:00-02:00", "EGP", "10.50"),
            order("o2", "2026-11-01T00:10:00Z", "EGP", "4.50"),
            order("o3", "2026-11-20T08:00:00Z", "USD", "7.00"),
        ],
    )]);
    let out = evaluate(&plan, &input).expect("eval");
    assert_eq!(out.rows.len(), 2);
    assert_eq!(out.rows[0].values["total"], num("15"));
    assert_eq!(out.rows[0].values["orders"], num("2"));
    assert_eq!(out.rows[0].values["placed_at"], s("2026-11-01"));
    assert_eq!(out.rows[0].values["latest"], s("2026-10-31T23:30:00-02:00"));
    assert_eq!(out.rows[1].values["currency"], s("USD"));
}

#[test]
fn windows_and_dedupes_need_a_total_order() {
    refuses(
        with(j(
            r#"{"w":{"op":"window","input":"order","partitionBy":["currency"],"orderBy":[{"column":"placed_at","direction":"asc"}],"columns":[{"name":"n","fn":"row_number"}]}}"#,
        )),
        "w",
        codes::ORDER_NOT_TOTAL,
    );
    refuses(
        with(j(
            r#"{"d":{"op":"dedupe","input":"lead","key":["email"],"orderBy":[{"column":"score","direction":"desc"}],"keep":"first"}}"#,
        )),
        "d",
        codes::ORDER_NOT_TOTAL,
    );
    let plan = admitted(
        with(j(
            r#"{"w":{"op":"window","input":"order","partitionBy":["currency"],"orderBy":[{"column":"placed_at","direction":"asc"},{"column":"id","direction":"asc"}],"columns":[{"name":"n","fn":"row_number"},{"name":"running","fn":"running_sum","column":"amount"},{"name":"previous","fn":"lag","column":"amount"},{"name":"after_next","fn":"lead","column":"amount","offset":2}]}}"#,
        )),
        "w",
    );
    let input = input_of(vec![(
        "order",
        vec![
            order("o2", "2026-11-02T00:00:00Z", "EGP", "2.00"),
            order("o1", "2026-11-01T00:00:00Z", "EGP", "1.00"),
            order("o3", "2026-11-01T00:00:00Z", "USD", "5.00"),
        ],
    )]);
    let out = evaluate(&plan, &input).expect("eval");
    let by_id: BTreeMap<_, _> = out
        .rows
        .iter()
        .map(|r| (format!("{:?}", r.values["id"]), r))
        .collect();
    let get = |id: &str, col: &str| &by_id[&format!("{:?}", s(id))].values[col];
    assert_eq!(get("o2", "n"), &num("2"));
    assert_eq!(get("o2", "running"), &num("3"));
    assert_eq!(get("o2", "previous"), &num("1"));
    assert_eq!(get("o1", "previous"), &RuntimeValue::Null);
    assert_eq!(get("o3", "n"), &num("1"));
    assert_eq!(get("o1", "after_next"), &RuntimeValue::Null);
    refuses(
        with(j(
            r#"{"w":{"op":"window","input":"order","partitionBy":[],"orderBy":[{"column":"id","direction":"asc"}],"columns":[{"name":"running","fn":"running_sum","column":"amount"}]}}"#,
        )),
        "w",
        "metric.validation.mixed_currency",
    );
    let dedupe = admitted(
        with(j(
            r#"{"d":{"op":"dedupe","input":"lead","key":["email"],"orderBy":[{"column":"score","direction":"desc"},{"column":"id","direction":"asc"}],"keep":"first"}}"#,
        )),
        "d",
    );
    let input = input_of(vec![(
        "lead",
        vec![
            row(
                "a",
                &[
                    ("email", s("x@example.com")),
                    ("source", s("csv")),
                    ("score", num("2")),
                ],
            ),
            row(
                "b",
                &[
                    ("email", s("x@example.com")),
                    ("source", s("form")),
                    ("score", num("5")),
                ],
            ),
        ],
    )]);
    let out = evaluate(&dedupe, &input).expect("eval");
    assert_eq!(out.grain, ["email"]);
    assert_eq!(out.rows.len(), 1);
    assert_eq!(out.rows[0].values["id"], s("b"));
}

#[test]
fn unions_need_one_shape() {
    refuses(
        with(j(
            r#"{"a":{"op":"project","input":"lead","columns":[{"name":"id","expression":"input.id"},{"name":"email","expression":"input.email"}]},"b":{"op":"project","input":"customer","columns":[{"name":"id","expression":"input.id"},{"name":"region","expression":"input.region"}]},"u":{"op":"union","inputs":["a","b"],"branch":"system"}}"#,
        )),
        "u",
        codes::UNION_SHAPE,
    );
    let plan = admitted(
        with(j(
            r#"{"a":{"op":"project","input":"lead","columns":[{"name":"id","expression":"input.id"},{"name":"email","expression":"input.email"}]},"b":{"op":"project","input":"customer","columns":[{"name":"id","expression":"input.id"},{"name":"email","expression":"input.email"}]},"u":{"op":"union","inputs":["a","b"],"branch":"system"}}"#,
        )),
        "u",
    );
    assert_eq!(plan.output_schema().grain, ["system", "id"]);
}

#[test]
fn projections_keep_the_grain() {
    for (nodes, out, code) in [
        (
            with(j(
                r#"{"p":{"op":"project","input":"order","columns":[{"name":"amount","expression":"input.amount"}]}}"#,
            )),
            "p",
            codes::GRAIN_DROPPED,
        ),
        (
            with(j(
                r#"{"p":{"op":"project","input":"order","columns":[{"name":"id","expression":"input.note ?? input.id"}]}}"#,
            )),
            "p",
            codes::GRAIN_DROPPED,
        ),
        (
            with(j(
                r#"{"f":{"op":"filter","input":"order","predicate":"input.amount"}}"#,
            )),
            "f",
            codes::TYPE_MISMATCH,
        ),
        (
            with(j(
                r#"{"f":{"op":"filter","input":"order","predicate":"input.missing > 1"}}"#,
            )),
            "f",
            codes::TYPE_MISMATCH,
        ),
        (
            with(j(
                r#"{"p":{"op":"project","input":"order","columns":[{"name":"id","expression":"input.id"},{"name":"id","expression":"input.id"}]}}"#,
            )),
            "p",
            codes::COLUMN_CONFLICT,
        ),
        (
            j(r#"{"o":{"op":"scan","input":"order"},"c":{"op":"scan","input":"customer"}}"#),
            "o",
            codes::INVALID_PLAN,
        ),
        (
            j(
                r#"{"a":{"op":"filter","input":"b","predicate":"true"},"b":{"op":"filter","input":"a","predicate":"true"}}"#,
            ),
            "a",
            codes::INVALID_PLAN,
        ),
    ] {
        refuses(nodes, out, code);
    }
}

fn pipeline() -> TransformPlan {
    admitted(
        with(j(
            r#"{"f":{"op":"filter","input":"order","predicate":"input.flat > 0"},"j":{"op":"join","left":"f","right":"customer","on":{"link":{"column":"id","link":"customer"}},"kind":"left","prefix":"c_"},"p":{"op":"project","input":"j","columns":[{"name":"id","expression":"input.id"},{"name":"region","expression":"input.c_region ?? \"none\""},{"name":"flat","expression":"input.flat"},{"name":"placed_at","expression":"input.placed_at"}]},"a":{"op":"aggregate","input":"p","groupBy":[{"column":"region"},{"column":"placed_at","grain":"week"}],"measures":[{"name":"total","fn":"sum","column":"flat"},{"name":"orders","fn":"count"}]},"w":{"op":"window","input":"a","partitionBy":["region"],"orderBy":[{"column":"placed_at","direction":"asc"}],"columns":[{"name":"rank","fn":"rank"}]}}"#,
        )),
        "w",
    )
}

prop_compose! {
    fn orders()(rows in prop::collection::vec((0u32..40, 0i64..5_000, 0usize..4), 0..30)) -> Vec<(String, String, String, String)> {
        rows.into_iter().enumerate().map(|(i, (day, cents, cust))| {
            (format!("o{i}"), format!("{}T12:00:00Z", add_days("2026-10-01", day)), format!("{}.{:02}", cents / 100, cents % 100), format!("c{cust}"))
        }).collect()
    }
}

fn bucket(date: &str, grain: TimeGrain) -> String {
    let bucketed = norn_checker::transform::eval::bucket(
        &norn_expr::Value::String(date.to_owned()),
        &norn_expr::Type::Date,
        grain,
    )
    .expect("bucket");
    let norn_expr::Value::String(text) = bucketed else {
        panic!("{bucketed:?}")
    };
    text
}

proptest! {
    #[test]
    fn evaluation_is_deterministic_under_input_order(rows in orders(), seed in any::<u64>()) {
        let plan = pipeline();
        let customers = vec![
            row("c0", &[("email", s("a@x")), ("region", s("north")), ("credit", num("0"))]),
            row("c1", &[("email", s("b@x")), ("region", s("south")), ("credit", num("0"))]),
            row("c2", &[("email", s("c@x")), ("region", s("north")), ("credit", num("0"))]),
        ];
        let build = |rows: &[(String, String, String, String)]| TransformInput {
            rows: BTreeMap::from([
                ("order".to_owned(), rows.iter().map(|(id, at, amt, _)| order(id, at, "EGP", amt)).collect()),
                ("customer".to_owned(), customers.clone()),
            ]),
            links: BTreeMap::from([(("order".to_owned(), "customer".to_owned()), rows.iter().map(|(id, _, _, c)| (id.clone(), vec![c.clone()])).collect())]),
        };
        let forward = evaluate(&plan, &build(&rows)).expect("forward");
        let mut shuffled = rows.clone();
        let len = shuffled.len().max(1);
        shuffled.rotate_left(usize::try_from(seed % u64::try_from(len).expect("len")).expect("rot"));
        shuffled.reverse();
        let backward = evaluate(&plan, &build(&shuffled)).expect("backward");
        prop_assert_eq!(&forward, &backward);
        let positive = rows.iter().filter(|(_, _, amt, _)| Decimal::parse(amt).expect("d") > Decimal::ZERO).count();
        let counted: i64 = forward.rows.iter().map(|r| {
            let RuntimeValue::Number(n) = &r.values["orders"] else { panic!("a count") };
            n.to_i64().expect("count")
        }).sum();
        prop_assert_eq!(usize::try_from(counted).expect("count"), positive);
        let members: usize = forward.rows.iter().map(|r| r.members.iter().filter(|m| m.alias == "order").count()).sum();
        prop_assert_eq!(members, positive);
    }

    #[test]
    fn calendar_buckets_follow_iso_utc(day in 0u32..3_000) {
        let date = add_days("2019-12-30", day);
        let week = bucket(&date, TimeGrain::Week);
        prop_assert_eq!(weekday(&week), 0);
        prop_assert!((0..7).contains(&days_between(&week, &date)));
        let month = bucket(&date, TimeGrain::Month);
        prop_assert!(month.ends_with("-01") && date.starts_with(&month[..8]));
        let quarter = bucket(&date, TimeGrain::Quarter);
        prop_assert!(matches!(&quarter[5..], "01-01" | "04-01" | "07-01" | "10-01"));
        prop_assert_eq!(bucket(&date, TimeGrain::Year), format!("{}-01-01", &date[..4]));
        prop_assert_eq!(bucket(&date, TimeGrain::Day), date);
    }
}

const MONTH_DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn leap(year: u32) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn add_days(start: &str, days: u32) -> String {
    let (mut y, mut m, mut d): (u32, u32, u32) = (
        start[..4].parse().expect("y"),
        start[5..7].parse().expect("m"),
        start[8..].parse().expect("d"),
    );
    for _ in 0..days {
        let len = MONTH_DAYS[usize::try_from(m - 1).expect("m")] + u32::from(m == 2 && leap(y));
        d += 1;
        if d > len {
            d = 1;
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
            }
        }
    }
    format!("{y:04}-{m:02}-{d:02}")
}

/// 0 = Monday, counted from the Monday 2019-12-30.
fn weekday(date: &str) -> u32 {
    days_between("2019-12-30", date) % 7
}

fn days_between(from: &str, to: &str) -> u32 {
    let (mut n, mut cur) = (0, from.to_owned());
    while cur != to {
        cur = add_days(&cur, 1);
        n += 1;
        assert!(n < 10_000, "{from} is after {to}");
    }
    n
}

fn upkept(upkeep: Value) -> Vec<ArtifactEnvelope> {
    let mut docs = ontology();
    let mut transform = view(
        with(j(r#"{"order":{"op":"scan","input":"order"}}"#)),
        "order",
    );
    for (k, v) in upkeep.as_object().expect("upkeep") {
        transform["payload"][k] = v.clone();
    }
    docs.push(transform);
    envelopes(docs)
}

#[test]
fn materialization_is_declared_and_checked() {
    for (upkeep, expected) in [
        (json!({"maintenance": "recompute_on_read"}), None),
        (
            json!({"maintenance": "materialized"}),
            Some(Materialization::OnRead { max_age_ms: None }),
        ),
        (
            json!({"maintenance": "materialized", "refresh": {"policy": "on_read", "maxAgeMs": 60_000}}),
            Some(Materialization::OnRead {
                max_age_ms: Some(60_000),
            }),
        ),
        (
            json!({"maintenance": "materialized", "refresh": {"policy": "manual"}}),
            Some(Materialization::Manual),
        ),
    ] {
        assert_eq!(admit_pool(&upkept(upkeep)).materialization, expected);
    }
    for refused in [
        json!({"maintenance": "recompute_on_read", "refresh": {"policy": "manual"}}),
        json!({"maintenance": "materialized", "refresh": {"policy": "manual", "maxAgeMs": 1}}),
        json!({"maintenance": "incremental"}),
    ] {
        let found = findings_of(&upkept(refused.clone()));
        assert!(
            found.iter().any(|f| f.code == codes::INVALID_PLAN
                || f.code == "derived.validation.incremental_not_supported"),
            "{refused}: {found:#?}"
        );
    }
}

fn shipments(nodes: Value, output: &str) -> Vec<ArtifactEnvelope> {
    let shipment = entity(
        "shop.Shipment",
        json!({"properties":[
            ir::primitive_property("lane", "text"),
            ir::property("weight", j(r#"{"kind":"decimal","scale":3,"additivity":{"kind":"additive"},"unitSource":["weight_unit"]}"#)),
            {"id":"weight_unit","type":ir::enum_type(&["kg","lb"])},
            {"id":"price","type":money()},
            {"id":"currency","type":ir::enum_type(&["USD","EGP"])},
            ir::property("fee", j(r#"{"kind":"decimal","scale":2,"additivity":{"kind":"additive"},"currencySource":{"property":"fee_currency"}}"#)),
            {"id":"fee_currency","type":ir::enum_type(&["USD"])}
        ]}),
    );
    let view = artifact(
        "shop.shipped",
        "derived",
        json!([ir::dependency("shop.Shipment", "entity", "0.1.0")]),
        json!({"viewVersion":"0.1","viewId":"shop.shipped","inputs":[{"artifactId":"shop.Shipment","kind":"entity","version":"0.1.0","alias":"s"}],"calc":{"kind":"relational","nodes":nodes,"output":output},"outputSchema":{},"maintenance":"recompute_on_read"}),
    );
    envelopes(vec![shipment, view])
}

#[test]
fn every_aggregate_of_a_quantity_groups_by_its_unit_and_currency() {
    let scan = j(r#"{"op":"scan","input":"s"}"#);
    let by = |keys: Value, measures: Value| json!({"s":scan,"a":{"op":"aggregate","input":"s","groupBy":keys,"measures":measures}});
    let refused = |nodes: Value, code: &str| {
        let found = findings_of(&shipments(nodes, "a"));
        assert!(
            found.iter().any(|f| f.code == code),
            "expected {code}, found {found:#?}"
        );
    };
    for func in ["sum", "min", "max", "count_distinct"] {
        refused(
            by(
                j(r#"[{"column":"lane"}]"#),
                json!([{"name":"w","fn":func,"column":"weight"}]),
            ),
            "metric.validation.mixed_unit",
        );
        refused(
            by(
                j(r#"[{"column":"lane"}]"#),
                json!([{"name":"p","fn":func,"column":"price"}]),
            ),
            "metric.validation.mixed_currency",
        );
    }
    assert_eq!(
        findings_of(&shipments(
            by(
                j(r#"[{"column":"lane"}]"#),
                j(r#"[{"name":"n","fn":"count"}]"#)
            ),
            "a"
        )),
        []
    );
    let distinct = admit_pool(&shipments(
        by(
            j(r#"[{"column":"currency"}]"#),
            j(r#"[{"name":"d","fn":"count_distinct","column":"price"}]"#),
        ),
        "a",
    ));
    assert_eq!(
        distinct.output_schema().column("d").expect("d").currency,
        None
    );
    let plan = admit_pool(&shipments(
        by(
            j(r#"[{"column":"weight_unit"},{"column":"currency"}]"#),
            j(
                r#"[{"name":"w","fn":"sum","column":"weight"},{"name":"heaviest","fn":"max","column":"weight"},{"name":"p","fn":"sum","column":"price"},{"name":"f","fn":"sum","column":"fee"}]"#,
            ),
        ),
        "a",
    ));
    let schema = plan.output_schema();
    for name in ["w", "heaviest"] {
        let units: Vec<_> = schema
            .column(name)
            .expect("col")
            .units
            .iter()
            .map(|u| u.property.as_str())
            .collect();
        assert_eq!(units, ["weight_unit"], "{name}");
    }
    assert_eq!(
        schema
            .column("p")
            .expect("p")
            .currency
            .as_ref()
            .map(|c| c.property.as_str()),
        Some("currency")
    );
    assert_eq!(schema.column("f").expect("f").currency, None);
    let win = |part: Value| {
        shipments(
            json!({"s":scan,"w":{"op":"window","input":"s","partitionBy":part,"orderBy":[{"column":"id","direction":"asc"}],"columns":[{"name":"to_date","fn":"running_sum","column":"weight"}]}}),
            "w",
        )
    };
    assert!(
        findings_of(&win(json!(["lane"])))
            .iter()
            .any(|f| f.code == "metric.validation.mixed_unit")
    );
    assert_eq!(findings_of(&win(json!(["weight_unit"]))), []);
}

#[test]
fn a_column_label_travels_with_the_column_and_a_blank_one_refuses() {
    let nodes = j(
        r#"{"s":{"op":"scan","input":"s"},"p":{"op":"project","input":"s","columns":[{"name":"id","expression":"input.id"},{"name":"lane","expression":"input.lane","label":"Lane"},{"name":"weight","expression":"input.weight"},{"name":"weight_unit","expression":"input.weight_unit"}]},"a":{"op":"aggregate","input":"p","groupBy":[{"column":"lane"},{"column":"weight_unit","label":"Unit"}],"measures":[{"name":"total","fn":"sum","column":"weight","label":"Total weight"},{"name":"n","fn":"count"}]},"w":{"op":"window","input":"a","partitionBy":["weight_unit"],"orderBy":[{"column":"lane","direction":"asc"}],"columns":[{"name":"place","fn":"row_number","label":"Place"}]}}"#,
    );
    let plan = admit_pool(&shipments(nodes.clone(), "w"));
    let label = |name: &str| {
        plan.output_schema()
            .column(name)
            .expect("col")
            .label
            .clone()
    };
    for (col, exp) in [
        ("lane", Some("Lane")),
        ("weight_unit", Some("Unit")),
        ("total", Some("Total weight")),
        ("place", Some("Place")),
        ("n", None),
    ] {
        assert_eq!(label(col).as_deref(), exp);
    }
    let mut blank = nodes;
    blank["a"]["measures"][1]["label"] = json!("  ");
    let found = findings_of(&shipments(blank, "w"));
    assert!(
        found.iter().any(|f| f.code == codes::INVALID_PLAN
            && f.span
                .as_ref()
                .is_some_and(|s| s.pointer.ends_with("/nodes/a/measures/1/label"))),
        "{found:#?}"
    );
}

#[test]
fn admission_refuses_an_expression_every_evaluation_would_refuse() {
    refuses(
        with(j(
            r#"{"f":{"op":"filter","input":"order","predicate":"input.amount > 0"}}"#,
        )),
        "f",
        codes::TYPE_MISMATCH,
    );
    let plan = admitted(
        with(j(
            r#"{"f":{"op":"filter","input":"order","predicate":"input.flat > 0"}}"#,
        )),
        "f",
    );
    let input = input_of(vec![(
        "order",
        vec![order("o1", "2026-11-02T10:00:00Z", "EGP", "80.00")],
    )]);
    assert_eq!(evaluate(&plan, &input).expect("eval").rows.len(), 1);
}

#[test]
fn exact_temporal_division_with_dynamic_divisor_admits_evaluates_and_refuses_zero()
-> Result<(), Box<dyn std::error::Error>> {
    let shift = entity(
        "shop.Shift",
        j(
            r#"{"properties":[{"id":"start_at","type":{"kind":"timestamp","timezone":"utc"}},{"id":"end_at","type":{"kind":"timestamp","timezone":"utc"}},{"id":"divisor","type":{"kind":"integer"}},{"id":"count","type":{"kind":"integer"}}]}"#,
        ),
    );
    let make_pool = |nodes: Value,
                     output: &str|
     -> Result<Vec<ArtifactEnvelope>, Box<dyn std::error::Error>> {
        let v = artifact(
            "shop.shift_view",
            "derived",
            json!([ir::dependency("shop.Shift", "entity", "0.1.0")]),
            json!({"viewVersion":"0.1","viewId":"shop.shift_view","inputs":[{"artifactId":"shop.Shift","kind":"entity","version":"0.1.0","alias":"shift"}],"calc":{"kind":"relational","nodes":nodes,"output":output},"outputSchema":{},"maintenance":"recompute_on_read"}),
        );
        Ok(vec![
            serde_json::from_value(shift.clone())?,
            serde_json::from_value(v)?,
        ])
    };
    let pool = make_pool(
        j(
            r#"{"s":{"op":"scan","input":"shift"},"f":{"op":"filter","input":"s","predicate":"round(seconds_between(timestamp(input.start_at), timestamp(input.end_at)) / input.divisor, 2, 'half_even') > 0"},"p":{"op":"project","input":"f","columns":[{"name":"id","expression":"input.id"},{"name":"rate_per_unit","expression":"round(seconds_between(timestamp(input.start_at), timestamp(input.end_at)) / input.divisor, 2, 'half_even')"}]}}"#,
        ),
        "p",
    )?;
    let plan = admit_pool(&pool);
    let mk = |id: &str, div: i64| {
        input_of(vec![(
            "shift",
            vec![row(
                id,
                &[
                    ("start_at", s("2026-03-09T14:00:00Z")),
                    ("end_at", s("2026-03-09T14:00:01Z")),
                    ("divisor", RuntimeValue::Number(Decimal::from(div))),
                    ("count", RuntimeValue::Number(Decimal::from(10_i64))),
                ],
            )],
        )])
    };
    let out =
        evaluate(&plan, &mk("s1", 3)).map_err(|e| format!("nonzero evaluation failed: {e:?}"))?;
    assert_eq!(out.rows.len(), 1);
    assert_eq!(
        out.rows
            .first()
            .ok_or("expected row")?
            .values
            .get("rate_per_unit"),
        Some(&RuntimeValue::Number(Decimal::parse("0.33")?))
    );
    assert!(
        evaluate(&plan, &mk("s-zero", 0)).is_err(),
        "zero divisor must fail closed at transform runtime"
    );
    let bad = findings_of(&make_pool(
        j(
            r#"{"s":{"op":"scan","input":"shift"},"f":{"op":"filter","input":"s","predicate":"input.count / input.divisor > 0"}}"#,
        ),
        "f",
    )?);
    assert!(
        bad.iter().any(|d| d.code == codes::TYPE_MISMATCH),
        "plain dynamic division must still refuse admission, got {bad:#?}"
    );
    Ok(())
}

#[test]
fn evaluate_shares_one_fuel_budget_across_rows_and_columns() {
    let mut plan = admitted(
        j(
            r#"{"s":{"op":"scan","input":"customer"},"p":{"op":"project","input":"s","columns":[{"name":"id","expression":"input.id"},{"name":"doubled","expression":"input.credit + input.credit"}]}}"#,
        ),
        "p",
    );
    let mk = |i: usize| {
        row(
            &format!("c-{i}"),
            &[
                ("email", s("a@b.c")),
                ("region", s("eu")),
                ("credit", RuntimeValue::Number(Decimal::from(10_i64))),
            ],
        )
    };
    plan.fuel_units = 200;
    assert!(evaluate(&plan, &input_of(vec![("customer", vec![mk(0)])])).is_ok());
    let many = input_of(vec![("customer", (0..100).map(mk).collect())]);
    assert_eq!(evaluate(&plan, &many), Err(EvalError::BoundExceeded));
    plan.fuel_units = 50_000;
    assert!(evaluate(&plan, &many).is_ok());
}

fn marked_customer_pool() -> Vec<Value> {
    let mut pool = ontology();
    for item in &mut pool {
        if item["artifactId"] == "shop.Customer" {
            for prop in item["payload"]["objectType"]["properties"]
                .as_array_mut()
                .expect("props")
            {
                if prop["id"] == "email" {
                    prop["markings"] = json!(["pii.email"]);
                }
            }
        }
    }
    pool.push(artifact("shop.markings", "entity", json!([]), j(r#"{"entityVersion":"2.0","markings":[{"id":"pii.email","label":"Email","severity":"high","category":"pii.contact","mask":{"kind":"redacted"}}]}"#)));
    pool
}

#[test]
fn a_transform_cannot_filter_or_order_by_a_marked_column() {
    let pool = marked_customer_pool();
    let check_view = |nodes: Value, output: &str| {
        let mut set = pool.clone();
        set.push(view(nodes, output));
        let set = envelopes(set);
        admit(set.last().expect("view"), &set, &BTreeSet::new())
    };
    for (label, nodes, out) in [
        (
            "filter on marked column",
            j(
                r#"{"s":{"op":"scan","input":"customer"},"f":{"op":"filter","input":"s","predicate":"input.email == 'a@b.c'"}}"#,
            ),
            "f",
        ),
        (
            "order by marked column",
            j(
                r#"{"s":{"op":"scan","input":"customer"},"w":{"op":"window","input":"s","partitionBy":["region"],"orderBy":[{"column":"email","direction":"asc"},{"column":"id","direction":"asc"}],"columns":[{"name":"rn","fn":"row_number"}]}}"#,
            ),
            "w",
        ),
        (
            "partition by marked column",
            j(
                r#"{"s":{"op":"scan","input":"customer"},"w":{"op":"window","input":"s","partitionBy":["email"],"orderBy":[{"column":"id","direction":"asc"}],"columns":[{"name":"rn","fn":"row_number"}]}}"#,
            ),
            "w",
        ),
        (
            "dedupe by marked key",
            j(
                r#"{"s":{"op":"scan","input":"customer"},"d":{"op":"dedupe","input":"s","key":["email"],"orderBy":[{"column":"id","direction":"asc"}],"keep":"first"}}"#,
            ),
            "d",
        ),
        (
            "whole-row closure predicate over marked schema",
            j(
                r#"{"s":{"op":"scan","input":"customer"},"f":{"op":"filter","input":"s","predicate":"some([input] as row, row.email == 'a@b.c')"}}"#,
            ),
            "f",
        ),
    ] {
        let err = check_view(nodes, out).expect_err(label);
        assert!(
            err.iter()
                .any(|d| d.code.as_str() == "question.validation.marked_field"),
            "{label}: {err:?}"
        );
    }
    let projected = check_view(j(r#"{"s":{"op":"scan","input":"customer"},"p":{"op":"project","input":"s","columns":[{"name":"id","expression":"input.id"},{"name":"email","expression":"input.email"}]}}"#), "p").expect("projection admits");
    assert!(
        projected
            .output_schema()
            .column("email")
            .expect("email")
            .markings
            .contains("pii.email")
    );
}

#[test]
fn runtime_origins_cover_whole_row_filter_partition_and_dedupe_keys() {
    let plan = admitted(
        j(
            r#"{"s":{"op":"scan","input":"customer"},"f":{"op":"filter","input":"s","predicate":"some([input] as row, row.region == 'north')"},"w":{"op":"window","input":"f","partitionBy":["region"],"orderBy":[{"column":"id","direction":"asc"}],"columns":[{"name":"rn","fn":"row_number"}]},"d":{"op":"dedupe","input":"w","key":["region"],"orderBy":[{"column":"id","direction":"asc"}],"keep":"first"}}"#,
        ),
        "d",
    );
    let origins = plan.filter_and_order_origins();
    for (ptr, col) in [
        ("/nodes/f/predicate", "email"),
        ("/nodes/w/partitionBy/0", "region"),
        ("/nodes/d/key/0", "region"),
    ] {
        assert!(
            origins.contains(&(ptr.to_owned(), "shop.Customer".to_owned(), col.to_owned())),
            "{origins:?}"
        );
    }
}
