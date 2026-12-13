//! VIEW-READ-1 / VIEW-ROWS-1 correspondences: a transform's rows, row lineage
//! and plan through the read routes, admitted against the installed set.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::needless_pass_by_value,
    missing_docs,
    reason = "transform route correspondence"
)]

use super::hosted_read::Mapping;
use hegel::generators as gs;
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::refusal::Refusal;
use norn_api::transform_routes::{
    TransformRowsParams, get_transform_plan, get_transform_rows, refresh_transform,
};
use norn_cell::engine::NativeEngine;

use super::governed::GovernedCommit as _;
use norn_cell::{CommitBatch, FactWriteRow, HostStore, LinkChange, StoreOptions};
use norn_ir::{Decimal, ObjectTypeDef, RuntimeValue as V};
use norn_kernel::LogicalTime;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const TRANSFORM: &str = "shop.revenue_by_region";
/// The same plan, materialized with a manual refresh (VIEW-MAT-1).
const STORED: &str = "shop.revenue_stored";
const CLOCK: u64 = 1_792_972_800_000;
const NOW: LogicalTime = LogicalTime::from_millis(CLOCK);

use crate::cell_fixture::{demo_query as scope, demo_scope as physical};

struct Policy;
impl Authorizer for Policy {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        let resource = request.access.resource().id.as_str();
        let allowed = match request.access.principal().subject_id.as_str() {
            "full" | "rowwise" | "nosub" => true,
            "pop" => request.capability == ReadCapability::Population || resource != "c-north",
            "noview" => resource != TRANSFORM,
            "nocust" => resource != "shop.Customer",
            _ => false,
        };
        let deny = || Err(Refusal::invalid("private policy diagnostic"));
        if allowed { Ok(()) } else { deny() }
    }
    /// `full` reads every row whatever its values; `rowwise` reads every
    /// row there is today, but under a rule decided row by row; `nosub` is
    /// `full` except on the row-less `shop.RushOrder`, decided row by row.
    fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
        let subject = request.access.principal().subject_id.as_str();
        let rush = request.access.resource().object_type == "shop.RushOrder";
        self.read(request).is_ok() && (subject == "full" || (subject == "nosub" && !rush))
    }
}

fn types() -> [Value; 3] {
    serde_json::from_str(r#"[{"name":"shop.Order","properties":[{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}],"links":[{"id":"customer","target":"shop.Customer","cardinality":{"to":"one","from":"many"}}]},{"name":"shop.Customer","properties":[{"id":"region","type":{"kind":"text"}}]},{"name":"shop.RushOrder","extends":"shop.Order","properties":[]}]"#).expect("types")
}

fn artifact(id: &str, kind: &str, dependencies: Value, payload: Value) -> Value {
    let mut doc: Value = serde_json::from_str(r#"{"irVersion":"0.1","namespace":"shop","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"provenance":{"source":"authoring_sdk"}}"#).expect("art");
    doc["artifactId"] = json!(id);
    doc["name"] = json!(id);
    doc["kind"] = json!(kind);
    doc["dependencies"] = dependencies;
    doc["payload"] = payload;
    doc
}

fn definitions() -> Vec<Value> {
    let [order, customer, rush] = types();
    let pin = |id: &str| json!({"artifactId": id, "kind": "entity", "version": "0.1.0", "required": true});
    let view: Value = serde_json::from_str(r#"{"viewVersion":"0.1","viewId":"shop.revenue_by_region","extensions":{"norn.drill/1":"customer"},"inputs":[{"artifactId":"shop.Order","kind":"entity","version":"0.1.0","alias":"order"},{"artifactId":"shop.Customer","kind":"entity","version":"0.1.0","alias":"customer"}],"calc":{"kind":"relational","output":"by_region","nodes":{"order":{"op":"scan","input":"order"},"customer":{"op":"scan","input":"customer"},"joined":{"op":"join","left":"order","right":"customer","on":{"link":{"column":"id","link":"customer"}},"kind":"left","prefix":"c_"},"regional":{"op":"project","input":"joined","columns":[{"name":"id","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"id"}}}],"result":0}}},{"name":"region","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"input","property":"c_region"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":2,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"unwrap","value":0}}],"result":3},"otherwise":{"lets":[{"id":4,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"const","value":{"kind":"text","value":"unknown"}}}],"result":4}}}],"result":2}}},{"name":"amount","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-1000000.00","hi":"1000000.00"},"op":{"kind":"read","path":{"alias":"input","property":"amount"}}}],"result":0}}}]},"by_region":{"op":"aggregate","input":"regional","groupBy":[{"column":"region"}],"measures":[{"name":"revenue","fn":"sum","column":"amount"}]}}},"outputSchema":{},"maintenance":"recompute_on_read"}"#).expect("view");
    let ent = |ty| json!({"entityVersion": "2.0", "objectType": ty});
    let rush_deps = json!([pin("shop.Order")]);
    let view_deps = json!([pin("shop.Order"), pin("shop.Customer")]);
    let mut docs = vec![
        artifact("shop.Order", "entity", json!([]), ent(order)),
        artifact("shop.Customer", "entity", json!([]), ent(customer)),
        artifact("shop.RushOrder", "entity", rush_deps, ent(rush)),
        artifact(TRANSFORM, "derived", view_deps, view),
    ];
    let mut stored = docs.last().expect("transform").clone();
    stored["artifactId"] = json!(STORED);
    stored["name"] = json!(STORED);
    stored["payload"]["viewId"] = json!(STORED);
    stored["payload"]["maintenance"] = json!("materialized");
    stored["payload"]["refresh"] = json!({"policy": "manual"});
    docs.push(stored);
    docs
}

fn amount(text: &str) -> V {
    V::from(Decimal::parse(text).unwrap())
}

fn model() -> norn_cell::Model {
    let objects = types().map(|v| serde_json::from_value::<ObjectTypeDef>(v).unwrap());
    norn_cell::Model::from_definitions(&objects, &[]).unwrap()
}

fn put(object_type: &str, key: &str, values: &[(&str, V)]) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: object_type.into(),
        key: key.into(),
        values: values
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect(),
    }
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

fn transform_host(
    definitions: &[Value],
    receipt: &str,
    batch: &CommitBatch,
) -> (DevHost<NativeEngine>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let model = model();
    {
        let mut store = HostStore::open(&path, model.clone(), StoreOptions::default()).unwrap();
        crate::cell_fixture::install_fixture(
            &mut store,
            &model,
            &batch.scope,
            serde_json::to_string(definitions).unwrap(),
            receipt,
            CLOCK,
        )
        .unwrap();
        store.commit(batch).unwrap();
    }
    let store = HostStore::open(&path, model, StoreOptions::default()).unwrap();
    let host = DevHost::from_store(store, physical(), |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy);
    (host, directory)
}

fn host() -> (DevHost<NativeEngine>, tempfile::TempDir) {
    transform_host(
        &definitions(),
        "synthetic-transform-v1",
        &CommitBatch {
            writes: vec![
                put("shop.Customer", "c-north", &[("region", V::from("north"))]),
                put("shop.Customer", "c-south", &[("region", V::from("south"))]),
                put("shop.Order", "o1", &[("amount", amount("10.00"))]),
                put("shop.Order", "o2", &[("amount", amount("2.50"))]),
                put("shop.Order", "o3", &[("amount", amount("4.00"))]),
                put("shop.Order", "o4", &[("amount", amount("1.00"))]),
            ],
            links: vec![
                link("o1", "c-north"),
                link("o2", "c-north"),
                link("o3", "c-south"),
            ],
            ..crate::cell_fixture::main_batch(physical().key(), CLOCK)
        },
    )
}

#[hegel::test(crate::hegel_cases(12))]
fn transform_reads_and_refreshes_follow_input_authority(tc: hegel::TestCase) {
    let actors = [
        "full", "rowwise", "nosub", "pop", "noview", "nocust", "stranger",
    ];
    let actor = tc
        .draw(crate::ints::<usize>(0, 7))
        .checked_sub(1)
        .map(|i| actors[i]);
    let transform = if tc.draw(gs::booleans()) {
        TRANSFORM
    } else {
        STORED
    };
    let (host, _directory) = host();
    let p = TransformRowsParams::default();
    let rows = |who, id| get_transform_rows(&host, &scope(), who, id, &p, &Mapping, NOW);
    let denial = serde_json::to_vec(&rows(None, TRANSFORM).unwrap_err()).unwrap();
    let wire = |r: Refusal| serde_json::to_vec(&r).unwrap();
    let reader = matches!(actor, Some("full" | "rowwise" | "nosub" | "pop" | "noview"));
    assert_eq!(rows(actor, transform).is_ok(), reader);
    let plan = get_transform_plan(&host, &scope(), actor, transform, &Mapping);
    assert_eq!(plan.map_err(wire).err(), (!reader).then(|| denial.clone()));
    if transform == STORED {
        let refreshed = refresh_transform(&host, &scope(), actor, STORED, &Mapping, NOW);
        assert_eq!(
            refreshed.map_err(wire).err(),
            (actor != Some("full")).then_some(denial)
        );
    }
}
