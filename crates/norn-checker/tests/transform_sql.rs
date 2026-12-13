#![allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixtures")]
#![allow(clippy::needless_pass_by_value, reason = "fixtures")]
#![allow(clippy::unwrap_in_result, reason = "fixtures")]
use super::transform::{num, row, s};
use crate::ir_fixture as ir;
use norn_checker::transform::admit;
use norn_checker::transform::eval::{TransformInput, evaluate};
use norn_checker::transform::sql::{SqlMeta, sql_artifact};
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
fn entity(name: &str, mut object_type: Value) -> ArtifactEnvelope {
    object_type["name"] = json!(name);
    serde_json::from_value(
        ir::Envelope::draft(&format!("{name}.entity"), "entity", "shop", name, "0.1.0")
            .scoped(ir::demo_scope())
            .authored(None)
            .payload(ir::entity(object_type)),
    )
    .expect("entity")
}
#[test]
fn a_declared_link_join_grouped_by_week_lowers_admits_and_evaluates() {
    let mut pool = vec![
        entity(
            "shop.Customer",
            json!({"properties": [ir::primitive_property("email", "text"), ir::primitive_property("region", "text")], "identity": [ir::object_type("email", json!(["email"]))]}),
        ),
        entity(
            "shop.Order",
            json!({"properties": [{"id": "placed_at", "type": {"kind": "timestamp", "timezone": "utc"}}, {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}, {"id": "rate", "type": {"kind": "decimal", "scale": 4}}, {"id": "note", "constraints": {"nullable": true}, "type": {"kind": "text"}}], "links": [ir::link("customer", "shop.Customer", "one", "many")]}),
        ),
    ];
    let sql = "SELECT c.region AS region, DATE_TRUNC('week', o.placed_at) AS week, SUM(o.amount) AS revenue, COUNT(*) AS orders FROM \"shop.Order\" o LEFT JOIN \"shop.Customer\" c ON o.customer = c.id WHERE o.amount > 0 GROUP BY c.region, DATE_TRUNC('week', o.placed_at)";
    let meta = SqlMeta {
        id: "shop.sql_view",
        title: "SQL view",
        version: "0.1.0",
        scope: ir::demo_scope(),
    };
    let artifact = sql_artifact(sql, &meta, &pool, &BTreeSet::new()).expect("lowered");
    let envelope: ArtifactEnvelope = serde_json::from_value(artifact.clone()).expect("envelope");
    pool.push(envelope.clone());
    let plan = admit(&envelope, &pool, &BTreeSet::new()).expect("admitted");
    assert!(
        artifact["payload"]["calc"]["nodes"]
            .as_object()
            .expect("nodes")
            .values()
            .any(|n| n["op"] == "join" && n["on"]["link"]["link"] == "customer")
    );
    assert_eq!(plan.output_schema().grain, ["region", "week"]);
    norn_testkit::hegel::Hegel::new(|tc| {
        let a = tc.draw(crate::checker_fixture::ints::<u32>(1, 9999));
        let b = tc.draw(crate::checker_fixture::ints::<u32>(1, 9999));
        let input = TransformInput {
            rows: BTreeMap::from([
                (
                    "o".to_owned(),
                    vec![
                        row(
                            "o1",
                            &[
                                ("placed_at", s("2026-11-02T10:00:00Z")),
                                ("amount", num(&a.to_string())),
                                ("rate", num("1")),
                            ],
                        ),
                        row(
                            "o2",
                            &[
                                ("placed_at", s("2026-11-03T10:00:00Z")),
                                ("amount", num(&b.to_string())),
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
        assert_eq!(
            out.rows[0].values["revenue"],
            num(&a.saturating_add(b).to_string())
        );
        assert_eq!(out.rows[0].values["orders"], num("2"));
    })
    .run();
}
