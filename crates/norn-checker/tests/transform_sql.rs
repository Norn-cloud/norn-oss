#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::needless_pass_by_value,
    clippy::unwrap_in_result,
    missing_docs,
    reason = "integration-test crate"
)]

//! VIEW-SQL-1: SQL is an authoring surface. It lowers to the closed operator
//! plan, the checker types that plan like any other, and anything without a
//! typed operator is refused rather than run.

use crate::ir_fixture as ir;
use std::collections::{BTreeMap, BTreeSet};

use norn_checker::transform::eval::{InputRow, TransformInput, evaluate};
use norn_checker::transform::sql::{SqlMeta, sql_artifact};
use norn_checker::transform::{TransformPlan, admit};
use norn_ir::{ArtifactEnvelope, Decimal, RuntimeValue};
use serde_json::{Value, json};

fn entity(name: &str, object_type: Value) -> ArtifactEnvelope {
    let mut object_type = object_type;
    object_type["name"] = json!(name);
    serde_json::from_value(
        ir::Envelope::draft(&format!("{name}.entity"), "entity", "shop", name, "0.1.0")
            .scoped(ir::demo_scope())
            .authored(None)
            .payload(ir::entity(json!(object_type))),
    )
    .expect("entity")
}

fn pool() -> Vec<ArtifactEnvelope> {
    vec![
        entity(
            "shop.Customer",
            json!({
                "properties": [
                    ir::primitive_property("email", "text"),
                    ir::primitive_property("region", "text")
                ],
                "identity": [ir::object_type("email", json!(["email"]))]
            }),
        ),
        entity(
            "shop.Order",
            json!({
                "properties": [
                    {"id": "placed_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                    {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}},
                    {"id": "rate", "type": {"kind": "decimal", "scale": 4}},
                    {"id": "note", "constraints": {"nullable": true}, "type": {"kind": "text"}}
                ],
                "links": [ir::link("customer", "shop.Customer", "one", "many")]
            }),
        ),
        entity(
            "shop.Lead",
            json!({
                "properties": [
                    ir::primitive_property("email", "text"),
                    ir::primitive_property("source", "text")
                ]
            }),
        ),
    ]
}

fn compile(sql: &str) -> Result<(Value, TransformPlan), Vec<norn_checker::Diagnostic>> {
    let pool = pool();
    let artifact = sql_artifact(
        sql,
        &SqlMeta {
            id: "shop.sql_view",
            title: "SQL view",
            version: "0.1.0",
            scope: json!({"orgId": "org_demo", "environmentId": "dev"}),
        },
        &pool,
        &BTreeSet::new(),
    )?;
    let envelope: ArtifactEnvelope = serde_json::from_value(artifact.clone()).expect("envelope");
    let mut all = pool;
    all.push(envelope.clone());
    let plan = admit(&envelope, &all, &BTreeSet::new())?;
    Ok((artifact, plan))
}

#[track_caller]
fn refused(sql: &str, code: &str) {
    let found = compile(sql).expect_err("refused");
    assert!(
        found.iter().any(|d| d.code == code),
        "{sql}: expected {code}, found {found:#?}"
    );
}

fn num(text: &str) -> RuntimeValue {
    RuntimeValue::Number(Decimal::parse(text).expect("decimal"))
}

fn s(text: &str) -> RuntimeValue {
    RuntimeValue::String(text.to_owned())
}

fn row(id: &str, values: &[(&str, RuntimeValue)]) -> InputRow {
    InputRow {
        id: id.to_owned(),
        version: 1,
        values: values
            .iter()
            .map(|(n, v)| ((*n).to_owned(), v.clone()))
            .collect(),
    }
}

#[test]
fn a_declared_link_join_grouped_by_week_lowers_admits_and_evaluates() {
    let (artifact, plan) = compile(
        "SELECT c.region AS region, DATE_TRUNC('week', o.placed_at) AS week, SUM(o.amount) AS revenue, COUNT(*) AS orders
         FROM \"shop.Order\" o LEFT JOIN \"shop.Customer\" c ON o.customer = c.id
         WHERE o.amount > 0
         GROUP BY c.region, DATE_TRUNC('week', o.placed_at)",
    )
    .expect("admitted");
    let nodes = &artifact["payload"]["calc"]["nodes"];
    assert!(
        nodes
            .as_object()
            .expect("nodes")
            .values()
            .any(|n| n["op"] == "join" && n["on"]["link"]["link"] == "customer")
    );
    assert_eq!(plan.output_schema().grain, ["region", "week"]);
    let input = TransformInput {
        rows: BTreeMap::from([
            (
                "o".to_owned(),
                vec![
                    row(
                        "o1",
                        &[
                            ("placed_at", s("2026-11-02T10:00:00Z")),
                            ("amount", num("10.00")),
                            ("rate", num("1")),
                        ],
                    ),
                    row(
                        "o2",
                        &[
                            ("placed_at", s("2026-11-03T10:00:00Z")),
                            ("amount", num("5.00")),
                            ("rate", num("1")),
                        ],
                    ),
                    row(
                        "o3",
                        &[
                            ("placed_at", s("2026-11-03T10:00:00Z")),
                            ("amount", num("0")),
                            ("rate", num("1")),
                        ],
                    ),
                ],
            ),
            (
                "c".to_owned(),
                vec![row("c1", &[("email", s("a@x")), ("region", s("north"))])],
            ),
        ]),
        links: BTreeMap::from([(
            ("o".to_owned(), "customer".to_owned()),
            BTreeMap::from([
                ("o1".to_owned(), vec!["c1".to_owned()]),
                ("o2".to_owned(), vec!["c1".to_owned()]),
            ]),
        )]),
    };
    let out = evaluate(&plan, &input).expect("evaluated");
    assert_eq!(out.rows.len(), 1);
    assert_eq!(out.rows[0].values["region"], s("north"));
    assert_eq!(out.rows[0].values["week"], s("2026-11-02"));
    assert_eq!(out.rows[0].values["revenue"], num("15"));
    assert_eq!(out.rows[0].values["orders"], num("2"));
}

/// The stack the bound tests run the dialect on, in KiB: 1024, or
/// `SQL_STACK_KIB`, the same 1 MiB a Worker's Wasm stack has. CI runs these
/// tests in the dev profile, whose frames are about five times the release
/// and wasm32 builds': the deepest input the bounds admit needs about
/// 850 KiB here, 175 KiB in a native release build and under 100 KiB in the
/// wasm32 release build, so passing here covers those builds with margin.
fn stack_bytes() -> usize {
    std::env::var("SQL_STACK_KIB")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1024)
        .saturating_mul(1024)
}

/// Runs `sql` through the dialect (parse, lower, admit) on a thread with the
/// bounded stack of [`stack_bytes`]; a stack overflow aborts the test binary.
fn on_a_small_stack(sql: String) -> Result<(), Vec<norn_checker::Diagnostic>> {
    std::thread::Builder::new()
        .stack_size(stack_bytes())
        .spawn(move || compile(&sql).map(|_| ()))
        .expect("spawn")
        .join()
        .expect("no panic")
}

fn filtered(condition: &str) -> String {
    format!("SELECT o.amount AS amount FROM \"shop.Order\" o WHERE {condition}")
}

/// The nested levels the dialect admits: an expression in a select item or
/// `WHERE` is the first, and each parenthesis, call argument, `CASE` branch,
/// window key, `NOT` or unary minus inside it is one more.
const NESTED_LEVELS: usize = 24;

/// The tallest tree the dialect builds: each operator, comparison, call or
/// `CASE` is one taller than its tallest operand, and a parenthesis adds
/// nothing.
const MAX_HEIGHT: usize = 64;

#[test]
fn the_tallest_tree_under_the_deepest_nesting_holds_on_the_bounded_stack() {
    let chain = MAX_HEIGHT - NESTED_LEVELS - 1;
    let innermost = format!("o.amount{}", " + o.amount".repeat(chain));
    let condition = (1..NESTED_LEVELS).fold(innermost, |inner, _| format!("({inner}) + o.amount"));
    on_a_small_stack(filtered(&format!("{condition} > 0"))).expect("admitted at both bounds");
}
