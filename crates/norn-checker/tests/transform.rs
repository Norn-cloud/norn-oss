#![allow(clippy::arithmetic_side_effects, reason = "fixtures")]
#![allow(clippy::expect_used, reason = "fixtures")]
#![allow(clippy::indexing_slicing, reason = "fixtures")]
#![allow(clippy::needless_pass_by_value, reason = "fixtures")]
#![allow(clippy::panic, clippy::string_slice, reason = "fixtures")]
#![allow(clippy::too_many_lines, reason = "fixtures")]
use crate::checker_fixture::ints;
use crate::ir_fixture as ir;
use norn_checker::Diagnostic;
use norn_checker::transform::eval::{InputRow, OutputRow, TransformInput, evaluate};
use norn_checker::transform::{TransformPlan, admit};
use norn_ir::metric::TimeGrain;
use norn_ir::{ArtifactEnvelope, Decimal, RuntimeValue};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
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
fn pipeline() -> TransformPlan {
    let flat_gt_0 = r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-999999999999999999","hi":"999999999999999999"},"op":{"kind":"read","path":{"alias":"input","hops":[],"property":"flat"}}},{"id":1,"ty":{"kind":"decimal","scale":2,"lo":"0.00","hi":"0.00"},"op":{"kind":"const","value":{"kind":"decimal","value":"0.00"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}"#;
    let id_read = r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","hops":[],"property":"id"}}}],"result":0}}"#;
    let flat_read = r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-999999999999999999","hi":"999999999999999999"},"op":{"kind":"read","path":{"alias":"input","hops":[],"property":"flat"}}}],"result":0}}"#;
    let placed_read = r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"input","hops":[],"property":"placed_at"}}}],"result":0}}"#;
    let region_coalesce = r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"input","hops":[],"property":"c_region"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":2,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"unwrap","value":0}}],"result":3},"otherwise":{"lets":[{"id":4,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"const","value":{"kind":"text","value":"none"}}}],"result":4}}}],"result":2}}"#;
    let body = format!(
        r#"{{"f":{{"op":"filter","input":"order","predicate":{flat_gt_0}}},"j":{{"op":"join","left":"f","right":"customer","on":{{"link":{{"column":"id","link":"customer"}}}},"kind":"left","prefix":"c_"}},"p":{{"op":"project","input":"j","columns":[{{"name":"id","expression":{id_read}}},{{"name":"region","expression":{region_coalesce}}},{{"name":"flat","expression":{flat_read}}},{{"name":"placed_at","expression":{placed_read}}}]}},"a":{{"op":"aggregate","input":"p","groupBy":[{{"column":"region"}},{{"column":"placed_at","grain":"week"}}],"measures":[{{"name":"total","fn":"sum","column":"flat"}},{{"name":"orders","fn":"count"}}]}},"w":{{"op":"window","input":"a","partitionBy":["region"],"orderBy":[{{"column":"placed_at","direction":"asc"}}],"columns":[{{"name":"rank","fn":"rank"}}]}}}}"#
    );
    admitted(with(j(&body)), "w")
}
type Order = (String, String, String, String);
fn orders(tc: &norn_testkit::hegel::TestCase) -> Vec<Order> {
    let (day, cents, cust) = (ints(0_u32, 39), ints(0_i64, 4_999), ints(0_usize, 3));
    let rows = tc.draw(gs::vecs(norn_testkit::hegel::tuples!(day, cents, cust)).max_size(29));
    let at = |day| format!("{}T12:00:00Z", add_days("2026-10-01", day));
    let amount = |cents: i64| format!("{}.{:02}", cents / 100, cents % 100);
    let order = |(i, (day, cents, cust)): (usize, (u32, i64, usize))| {
        (format!("o{i}"), at(day), amount(cents), format!("c{cust}"))
    };
    rows.into_iter().enumerate().map(order).collect()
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
#[test]
fn evaluation_is_deterministic_under_input_order() {
    crate::checker_fixture::hegel(256, |tc| {
        let rows = orders(&tc);
        let seed = tc.draw(gs::integers::<u64>());
        let plan = pipeline();
        let customer = |(id, email, region): (&str, &str, &str)| {
            row(
                id,
                &[
                    ("email", s(email)),
                    ("region", s(region)),
                    ("credit", num("0")),
                ],
            )
        };
        let customers = [
            ("c0", "a@x", "north"),
            ("c1", "b@x", "south"),
            ("c2", "c@x", "north"),
        ];
        let customers: Vec<_> = customers.into_iter().map(customer).collect();
        let build = |rows: &[Order]| {
            let orders = rows
                .iter()
                .map(|(id, at, amt, _)| order(id, at, "EGP", amt));
            let links = rows
                .iter()
                .map(|(id, _, _, c)| (id.clone(), vec![c.clone()]));
            let rows = [("order", orders.collect()), ("customer", customers.clone())];
            let rows = rows.map(|(name, rows)| (name.to_owned(), rows));
            let link = ("order".to_owned(), "customer".to_owned());
            TransformInput {
                rows: BTreeMap::from(rows),
                links: BTreeMap::from([(link, links.collect())]),
            }
        };
        let forward = evaluate(&plan, &build(&rows)).expect("forward");
        let mut shuffled = rows.clone();
        let len = shuffled.len().max(1);
        shuffled
            .rotate_left(usize::try_from(seed % u64::try_from(len).expect("len")).expect("rot"));
        shuffled.reverse();
        let backward = evaluate(&plan, &build(&shuffled)).expect("backward");
        assert_eq!(&forward, &backward);
        let positive = |(_, _, amt, _): &&Order| Decimal::parse(amt).expect("d") > Decimal::ZERO;
        let positive = rows.iter().filter(positive).count();
        let count = |r: &OutputRow| match &r.values["orders"] {
            RuntimeValue::Number(n) => n.to_i64().expect("count"),
            other => panic!("a count: {other:?}"),
        };
        let counted: i64 = forward.rows.iter().map(count).sum();
        assert_eq!(usize::try_from(counted).expect("count"), positive);
        let members = |r: &OutputRow| r.members.iter().filter(|m| m.alias == "order").count();
        assert_eq!(forward.rows.iter().map(members).sum::<usize>(), positive);
    });
}
#[test]
fn calendar_buckets_follow_iso_utc() {
    crate::checker_fixture::hegel(256, |tc| {
        let day = tc.draw(ints(0_u32, 2999));
        let date = add_days("2019-12-30", day);
        let week = bucket(&date, TimeGrain::Week);
        assert_eq!(weekday(&week), 0);
        assert!((0..7).contains(&days_between(&week, &date)));
        let month = bucket(&date, TimeGrain::Month);
        assert!(month.ends_with("-01") && date.starts_with(&month[..8]));
        let quarter = bucket(&date, TimeGrain::Quarter);
        assert!(["01-01", "04-01", "07-01", "10-01"].contains(&&quarter[5..]));
        assert_eq!(
            bucket(&date, TimeGrain::Year),
            format!("{}-01-01", &date[..4])
        );
        assert_eq!(bucket(&date, TimeGrain::Day), date);
    });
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
