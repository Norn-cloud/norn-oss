#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::needless_pass_by_value,
    clippy::unnecessary_wraps,
    missing_docs,
    reason = "VIEW-ROWS-1 native conformance"
)]

use crate::hegel_support::{TestCase, cases, draw};
use std::collections::{BTreeMap, BTreeSet};

use super::builders::put_row;
use norn_cell::compute::transform::{RowAccess, TransformMember, TransformResult, TransformRow};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, CommitBatch, FactWriteRow, HostStore, LinkChange, Model, ObjectRecord};
use norn_checker::transform::{TransformPlan, admit};
use norn_ir::{ArtifactEnvelope, Decimal, ObjectTypeDef, RuntimeValue as V};
use serde_json::{Value, json};

const WORLD: &str = "synthetic-k1";
const SCOPE: &str = "synthetic";
const TYPES_JSON: &str = r#"[{"name":"shop.Order","properties":[{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}},{"id":"placed_at","type":{"kind":"timestamp","timezone":"utc"}}],"links":[{"id":"customer","target":"shop.Customer","cardinality":{"to":"one","from":"many"}}]},{"name":"shop.Customer","properties":[{"id":"region","type":{"kind":"text"}}]}]"#;
const VIEW_JSON: &str = r#"{"irVersion":"0.1","artifactId":"shop.revenue_by_region","kind":"derived","namespace":"shop","name":"shop.revenue_by_region","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"shop.Order","kind":"entity","version":"0.1.0","required":true},{"artifactId":"shop.Customer","kind":"entity","version":"0.1.0","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"viewVersion":"0.1","viewId":"shop.revenue_by_region","inputs":[{"artifactId":"shop.Order","kind":"entity","version":"0.1.0","alias":"order"},{"artifactId":"shop.Customer","kind":"entity","version":"0.1.0","alias":"customer"}],"calc":{"kind":"relational","output":"ranked","nodes":{"order":{"op":"scan","input":"order"},"customer":{"op":"scan","input":"customer"},"joined":{"op":"join","left":"order","right":"customer","on":{"link":{"column":"id","link":"customer"}},"kind":"left","prefix":"c_"},"regional":{"op":"project","input":"joined","columns":[{"name":"id","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"id"}}}],"result":0}}},{"name":"region","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"input","property":"c_region"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":2,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"unwrap","value":0}}],"result":3},"otherwise":{"lets":[{"id":4,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"const","value":{"kind":"text","value":"unknown"}}}],"result":4}}}],"result":2}}},{"name":"amount","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-1000000.00","hi":"1000000.00"},"op":{"kind":"read","path":{"alias":"input","property":"amount"}}}],"result":0}}},{"name":"placed_at","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"input","property":"placed_at"}}}],"result":0}}}]},"weekly":{"op":"aggregate","input":"regional","groupBy":[{"column":"region"},{"column":"placed_at","grain":"week"}],"measures":[{"name":"revenue","fn":"sum","column":"amount"},{"name":"orders","fn":"count"}]},"ranked":{"op":"window","input":"weekly","partitionBy":["region"],"orderBy":[{"column":"placed_at","direction":"asc"}],"columns":[{"name":"week_number","fn":"row_number"},{"name":"to_date","fn":"running_sum","column":"revenue"}]}}},"outputSchema":{}}}"#;

fn plan_with(upkeep: Value) -> TransformPlan {
    let types: Vec<Value> = serde_json::from_str(TYPES_JSON).expect("types");
    let entity = |obj: Value| -> ArtifactEnvelope {
        let name = obj["name"].as_str().expect("name").to_owned();
        serde_json::from_value(json!({
            "irVersion": "0.1", "artifactId": name, "kind": "entity", "namespace": "shop",
            "name": name, "version": "0.1.0", "lifecycle": "draft",
            "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
            "provenance": {"source": "authoring_sdk"},
            "payload": {"entityVersion": "2.0", "objectType": obj}
        }))
        .expect("entity")
    };
    let mut view: Value = serde_json::from_str(VIEW_JSON).expect("view");
    for (key, value) in upkeep.as_object().expect("upkeep") {
        view["payload"][key] = value.clone();
    }
    let view: ArtifactEnvelope = serde_json::from_value(view).expect("view");
    let pool: Vec<_> = types
        .into_iter()
        .map(entity)
        .chain(std::iter::once(view))
        .collect();
    admit(&pool[2], &pool, &BTreeSet::new()).expect("admitted")
}
fn plan() -> TransformPlan {
    plan_with(json!({"maintenance": "recompute_on_read"}))
}
fn store() -> HostStore {
    let objects: Vec<ObjectTypeDef> = serde_json::from_str(TYPES_JSON).expect("types");
    let model = Model::from_definitions(&objects, &[]).expect("model");
    HostStore::open_in_memory(model).expect("store")
}
fn put(object_type: &str, key: &str, values: &[(&str, V)]) -> FactWriteRow {
    let map = values
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();
    put_row(object_type, key, map)
}
fn decimal(text: &str) -> V {
    V::from(Decimal::parse(text).expect("decimal"))
}
fn order(id: &str, amount: &str, at: &str) -> FactWriteRow {
    put(
        "shop.Order",
        id,
        &[("amount", decimal(amount)), ("placed_at", V::from(at))],
    )
}
fn link(order: &str, customer: &str) -> LinkChange {
    LinkChange::Add {
        object_type: "shop.Order".into(),
        link: "customer".into(),
        source: order.into(),
        target: customer.into(),
        target_type: Some("shop.Customer".into()),
        values: BTreeMap::new(),
    }
}
fn load(store: &mut HostStore, amount: u32) {
    let batch = CommitBatch {
        world: WORLD.into(),
        scope: SCOPE.into(),
        logical_time: 1_792_972_800_000,
        writes: vec![
            put("shop.Customer", "c-north", &[("region", V::from("north"))]),
            put("shop.Customer", "c-south", &[("region", V::from("south"))]),
            order("o1", &amount.to_string(), "2026-11-02T09:00:00Z"),
            order("o2", "5.50", "2026-11-03T09:00:00Z"),
            order("o3", "7.25", "2026-11-10T09:00:00Z"),
            order("o4", "1.00", "2026-11-10T10:00:00Z"),
            order("o5", "2.00", "2026-11-11T10:00:00Z"),
        ],
        links: vec![
            link("o1", "c-north"),
            link("o2", "c-north"),
            link("o3", "c-north"),
            link("o4", "c-south"),
        ],
        ..CommitBatch::default()
    };
    store.commit(&batch).expect("commit");
}
fn row<'r>(result: &'r TransformResult, region: &str, week: &str) -> &'r TransformRow {
    result
        .rows
        .iter()
        .find(|r| r.values["region"] == V::from(region) && r.values["placed_at"] == V::from(week))
        .expect("row")
}
fn correct(store: &mut HostStore) {
    let batch = CommitBatch {
        world: WORLD.into(),
        scope: SCOPE.into(),
        logical_time: 1_792_972_900_000,
        writes: vec![order("o2", "6.50", "2026-11-03T09:00:00Z")],
        ..CommitBatch::default()
    };
    store.commit(&batch).expect("correction");
}
fn whole(_record: &ObjectRecord) -> Result<RowAccess, CellError> {
    Ok(RowAccess::Read)
}
fn north_first_week(result: &TransformResult) -> V {
    row(result, "north", "2026-11-02").values["revenue"].clone()
}

#[hegel::test(cases(12))]
fn access_and_lineage_follow_visible_members(tc: TestCase) {
    let amount = draw(&tc, 1u32..10_000);
    let foreign = draw(&tc, "other[a-z]{1,8}");
    let mut store = store();
    store.bind("scope", SCOPE).expect("bound");
    load(&mut store, amount);
    let plan = plan();
    assert!(matches!(
        store.evaluate_transform(&plan, WORLD, &foreign, whole),
        Err(CellError::ComputeRefused("core.compute.stale_input"))
    ));
    let result = store
        .evaluate_transform(&plan, WORLD, SCOPE, whole)
        .expect("live");
    assert!(result.complete);
    assert_eq!(result.grain, ["region", "placed_at"]);
    assert_eq!(result.revision, store.verified_head().expect("head"));
    assert_eq!(result.node_rows.get("order"), Some(&5));
    assert_eq!(result.node_rows.get("customer"), Some(&2));
    assert_eq!(result.node_rows.get("joined"), Some(&5));
    assert_eq!(
        result.node_rows.get("ranked"),
        Some(&u64::try_from(result.rows.len()).expect("count"))
    );
    let north = row(&result, "north", "2026-11-02");
    let sum = decimal(&format!("{}.5", amount.saturating_add(5)));
    assert_eq!(north.values["revenue"], sum);
    assert_eq!(north.values["orders"], decimal("2"));
    assert_eq!(north.values["week_number"], decimal("1"));
    assert_eq!(
        row(&result, "north", "2026-11-09").values["to_date"],
        decimal(&format!("{}.75", amount.saturating_add(12)))
    );
    assert_eq!(
        row(&result, "unknown", "2026-11-09").values["revenue"],
        decimal("2")
    );
    assert_eq!(
        north
            .members
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["c-north", "o1", "o2"]
    );
    assert!(north.members.contains(&TransformMember {
        alias: "order".into(),
        object_type: "shop.Order".into(),
        id: "o1".into(),
        version: 1
    }));
    assert_eq!(
        store
            .evaluate_transform(&plan, WORLD, SCOPE, whole)
            .expect("repeat"),
        result
    );
    let restricted = store
        .evaluate_transform(&plan, WORLD, SCOPE, |rec| {
            Ok(match rec.id.as_str() {
                "c-north" => RowAccess::Count,
                "o4" => RowAccess::None,
                _ => RowAccess::Read,
            })
        })
        .expect("restricted");
    assert!(!restricted.complete);
    assert_eq!(
        restricted.withheld,
        BTreeMap::from([("customer".to_owned(), 1)])
    );
    assert!(
        restricted
            .rows
            .iter()
            .all(|r| r.values["region"] != V::from("north")
                && r.values["region"] != V::from("south"))
    );
    assert!(
        restricted
            .rows
            .iter()
            .flat_map(|r| &r.members)
            .all(|m| m.id != "c-north" && m.id != "o4")
    );
    assert_eq!(
        row(&restricted, "unknown", "2026-11-02").values["revenue"],
        sum
    );
    correct(&mut store);
    let corrected = store
        .evaluate_transform(&plan, WORLD, SCOPE, whole)
        .expect("corrected");
    assert_ne!(corrected.lineage_pin, result.lineage_pin);
    assert_eq!(
        north_first_week(&corrected),
        decimal(&format!("{}.5", amount.saturating_add(6)))
    );
}

fn partial_access_bypasses_cache(store: &mut HostStore, plan: &TransformPlan) {
    for count in [true, false] {
        let access = |r: &ObjectRecord| {
            Ok(match (count, r.id.as_str()) {
                (true, "c-north") => RowAccess::Count,
                (false, "o4") => RowAccess::None,
                _ => RowAccess::Read,
            })
        };
        let partial = store
            .serve_transform(plan, (WORLD, SCOPE), access, 1600)
            .expect("partial");
        assert_eq!(partial.materialization, None);
        assert_eq!(
            partial.result,
            store
                .evaluate_transform(plan, WORLD, SCOPE, access)
                .expect("authorized")
        );
        if count {
            assert!(
                !partial.result.complete
                    && partial
                        .result
                        .rows
                        .iter()
                        .all(|r| r.values["region"] != V::from("north"))
            );
        } else {
            assert!(
                partial
                    .result
                    .rows
                    .iter()
                    .flat_map(|r| &r.members)
                    .all(|m| m.id != "o4")
            );
        }
        assert_eq!(
            store
                .refresh_transform(plan, (WORLD, SCOPE), access, 1700)
                .expect("partial refresh"),
            None
        );
    }
}

#[hegel::test(cases(12))]
fn materializations_follow_their_authorized_frontier(tc: TestCase) {
    let amount = draw(&tc, 1u32..1000);
    let age = draw(&tc, 2000u64..100_000);
    let world = draw(&tc, "world-[a-z]{1,12}");
    for policy in ["manual", "bounded", "immediate"] {
        let plan = plan_with(match policy {
            "manual" => json!({"maintenance":"materialized","refresh":{"policy":"manual"}}),
            "bounded" => {
                json!({"maintenance":"materialized","refresh":{"policy":"on_read","maxAgeMs":age}})
            }
            _ => json!({"maintenance":"materialized"}),
        });
        let mut store = store();
        load(&mut store, amount);
        let serve = |s: &mut HostStore, time| {
            s.serve_transform(&plan, (WORLD, SCOPE), whole, time)
                .expect("serve")
        };
        let first = serve(&mut store, 1000);
        let original = store
            .evaluate_transform(&plan, WORLD, SCOPE, whole)
            .expect("live");
        assert_eq!(first.result, original);
        assert_eq!(first.materialization.is_none(), policy == "manual");
        if policy == "manual" {
            assert!(
                !store
                    .refresh_transform(&plan, (WORLD, SCOPE), whole, 1000)
                    .expect("refresh")
                    .expect("whole")
                    .stale
            );
            let other = store
                .serve_transform(&plan, (&world, SCOPE), whole, 2000)
                .expect("other");
            assert!(other.materialization.is_none() && other.result.rows.is_empty());
        }
        let cached = serve(&mut store, 1500);
        assert_eq!(cached.result, original);
        let label = cached.materialization.expect("stored");
        assert!(!label.stale);
        assert_eq!(label.refreshed_at_ms, 1000);
        if policy == "immediate" {
            partial_access_bypasses_cache(&mut store, &plan);
            let after = serve(&mut store, 1800);
            assert_eq!(after.result, original);
            assert_eq!(after.materialization, Some(label));
        }
        correct(&mut store);
        let current = store
            .evaluate_transform(&plan, WORLD, SCOPE, whole)
            .expect("live");
        let expiry = age.saturating_add(2000);
        let time = if policy == "immediate" { 2000 } else { expiry };
        if policy != "immediate" {
            let stale = serve(&mut store, if policy == "manual" { expiry } else { 2000 });
            let label = stale.materialization.expect("stored");
            assert!(label.stale && label.frontier == original.revision);
            assert_eq!(label.refreshed_at_ms, 1000);
            assert_eq!(stale.result, original);
            if policy == "manual" {
                store
                    .refresh_transform(&plan, (WORLD, SCOPE), whole, time)
                    .expect("manual refresh")
                    .expect("whole");
            }
        }
        let refreshed = serve(&mut store, time);
        let label = refreshed.materialization.expect("refreshed");
        assert_eq!((label.stale, label.refreshed_at_ms), (false, time));
        assert_eq!(refreshed.result, current);
    }
}
