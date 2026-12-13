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
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::object_review::get_object_lineage_at;
use norn_api::privacy::{DisclosedTransformLineage, REDACTED_TEXT};
use norn_api::refusal::Refusal;
use norn_api::transform_routes::{
    NornRefresh, TransformRowsParams, get_transform_plan, get_transform_row_lineage,
    get_transform_rows, refresh_transform,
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

use crate::cell_fixture::{demo_query as scope, demo_scope as physical, writes};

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

fn assert_refused(refused: &Refusal, status: u16, code: &str) {
    assert_eq!((refused.status, refused.code.as_str()), (status, code));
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

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn lineage_at_a_recreated_sibling_is_the_uniform_404(generated in "law_[a-z]{4,10}") {
        let (host, directory) = host();
        drop(host);
        let path = directory.path().join("cell.sqlite");
        let mut store = HostStore::open(&path, model(), StoreOptions::default()).unwrap();
        let five = amount("5.00");
        let rows = [
            put("shop.RushOrder", "o9", &[("amount", five.clone())]),
            FactWriteRow::Delete { object_type: "shop.RushOrder".into(), key: "o9".into() },
        ];
        let mut commit = |tick: u64, row: FactWriteRow| {
            let at = CLOCK.saturating_add(tick);
            store.commit(&writes(physical().key(), at, vec![row]))
        };
        for (tick, row) in (1_u64..).zip(rows) {
            commit(tick, row).unwrap();
        }
        let reused = commit(3, put("shop.Order", "o9", &[("amount", five)]))
            .expect_err("an identity is never reused as another type");
        assert!(format!("{reused:?}").contains("IdentityReuse"), "{reused:?}");
        let host =
        DevHost::from_store(store, physical(), |command| command.payload.clone()).unwrap().with_authorizer(Policy);
        let lineage = |key| get_object_lineage_at(&host, &scope(), Some("full"), key, &Mapping);
        let absent = lineage(("shop.Order", generated.as_str(), 1)).expect_err("absent");
        assert_eq!(absent.status, 404, "{absent:?}");
        for object_type in ["shop.RushOrder", "shop.Order"] {
            for version in [1, 2, 3] {
                let refusal = lineage((object_type, "o9", version)).expect_err("no mapping lineage");
                assert_eq!(
                    serde_json::to_string(&refusal).unwrap(),
                    serde_json::to_string(&absent).unwrap(),
                    "{object_type} v{version}"
                );
            }
        }
    }
}

fn params(limit: Option<&str>, after: Option<&str>) -> TransformRowsParams {
    TransformRowsParams {
        limit: limit.map(str::to_owned),
        after: after.map(str::to_owned),
    }
}

fn full_lineage(host: &DevHost<NativeEngine>, row: &str) -> DisclosedTransformLineage {
    get_transform_row_lineage(host, &scope(), Some("full"), TRANSFORM, row, &Mapping, NOW)
        .expect("lineage")
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn rows_page_with_lineage_under_the_installed_plan(generated in "0:nope[a-z]{8}") {
        let (host, _directory) = host();
        let rows = |limit, after| {
            get_transform_rows(&host, &scope(), Some("full"), TRANSFORM, &params(limit, after), &Mapping, NOW)
        };
        let page = rows(None, None).expect("rows");
        assert!(page.complete);
        assert_eq!(page.grain, ["region"]);
        assert_eq!(page.total_rows, 3);
        let regions: Vec<&V> = page.rows.iter().map(|row| &row.values["region"]).collect();
        assert_eq!(regions, [&V::from("north"), &V::from("south"), &V::from("unknown")]);
        assert_eq!(page.rows[0].values["revenue"], amount("12.5"));
        assert_eq!(page.rows[0].member_count, 3);
        let revenue = page.columns.iter().find(|c| c.name == "revenue").expect("column");
        assert_eq!(revenue.additivity, "additive");
        assert_eq!(revenue.origins[0].property, "amount");
        let first = rows(Some("1"), None).expect("first page");
        let cursor = first.next_after.as_deref().expect("more rows");
        let second = rows(Some("2"), Some(cursor)).expect("second page");
        assert_eq!(second.rows.len(), 2);
        assert_eq!(second.next_after, None);
        let forged = rows(None, Some(generated.as_str())).expect_err("a cursor from another snapshot");
        assert_eq!(forged.code, "transform.snapshot_moved");
        let lineage = full_lineage(&host, &page.rows[0].row_id);
        let members: Vec<(&str, &str)> = lineage.members.iter().map(|m| (m.input.as_str(), m.id.as_str())).collect();
        assert_eq!(members, [("customer", "c-north"), ("order", "o1"), ("order", "o2")]);
        let destinations: Vec<_> =
        lineage.members.iter().filter_map(|m| m.drill_to.as_ref()).map(|d| (&*d.object_type, &*d.id)).collect();
        assert_eq!(destinations, [("shop.Customer", "c-north")]);
        let plan = get_transform_plan(&host, &scope(), Some("full"), TRANSFORM, &Mapping).expect("plan");
        let ops: Vec<&str> = plan.nodes.iter().map(|node| node.op.as_str()).collect();
        assert_eq!(ops.last(), Some(&"aggregate"));
        assert_eq!(plan.output, "by_region");
        assert_eq!(plan.inputs.len(), 2);
    }
    #[test]
    fn sql_compiles_against_the_installed_definitions_and_never_runs(generated in "metric_[a-z]{4,10}") {
        use norn_api::transform_routes::{CompileTransformRequest, compile_transform};
        let (host, _directory) = host();
        let compile = |sql: &str| {
            compile_transform(
                &host,
                &scope(),
                Some("full"),
                &CompileTransformRequest {
                    id: "shop.by_region".into(),
                    title: "By region".into(),
                    version: "0.1.0".into(),
                    sql: sql.into(),
                },
            )
                .expect("compiled")
        };
        let admitted = compile(
            "SELECT c.region AS region, SUM(o.amount) AS revenue \
            FROM \"shop.Order\" o LEFT JOIN \"shop.Customer\" c ON o.customer = c.id GROUP BY c.region",
        );
        assert!(admitted.admitted, "{:?}", admitted.diagnostics);
        let plan = admitted.plan.expect("plan");
        assert!(plan.nodes.iter().any(|node| node.op == "join"));
        assert_eq!(plan.nodes.last().map(|n| n.op.as_str()), Some("aggregate"));
        let refused = compile(&format!("SELECT o.amount AS {generated} FROM \"shop.Order\" o ORDER BY o.amount"));
        assert!(!refused.admitted);
        assert_eq!(refused.diagnostics[0].code, "derived.validation.sql_unsupported");
        assert!(refused.artifact.is_none());
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn transform_capability_matrix_covers_read_and_refresh(generated in "shop[.]absent_[a-z]{5}") {
        let (host, _directory) = host();
        let p = params(None, None);
        let rows = |actor, id| get_transform_rows(&host, &scope(), actor, id, &p, &Mapping, NOW);
        let refresh = |actor, id| refresh_transform(&host, &scope(), actor, id, &Mapping, NOW);
        let denied = rows(None, TRANSFORM).expect_err("anonymous");
        assert_eq!(denied.status, 403);
        let denial = serde_json::to_vec(&denied).unwrap();
        for (actor, transform) in
        [(None, TRANSFORM), (None, STORED), (Some("nocust"), TRANSFORM), (Some("nocust"), STORED)]
        {
            let refused = rows(actor, transform).expect_err("denied");
            assert_eq!(serde_json::to_vec(&refused).unwrap(), denial);
            let plan = get_transform_plan(&host, &scope(), actor, transform, &Mapping);
            assert_eq!(serde_json::to_vec(&plan.expect_err("plan")).unwrap(), denial);
        }
        assert!(
            [TRANSFORM, STORED].iter().all(|transform| rows(Some("noview"), transform).is_ok()),
            "a transform id is not an authority resource"
        );
        let missing = rows(Some("full"), generated.as_str()).expect_err("undeclared");
        assert_refused(&missing, 404, "transform.not_found");
        let before = rows(Some("full"), STORED).expect("live before refresh");
        assert_eq!(before.materialization, None);
        let refused = refresh(Some("pop"), STORED).expect_err("population only");
        assert_eq!(serde_json::to_vec(&refused).unwrap(), denial);
        let state = refresh(Some("full"), STORED).expect("refreshed");
        assert!(!state.stale);
        assert_eq!(state.refreshed_at_ms, CLOCK);
        let page = rows(Some("full"), STORED).expect("stored rows");
        assert_eq!(page.materialization.as_ref(), Some(&state));
        assert_eq!(page.commits, state.frontier);
        let live = rows(Some("full"), TRANSFORM).expect("live rows");
        assert_eq!(page.rows, live.rows);
        for actor in ["pop", "rowwise", "nosub"] {
            let refused = refresh(Some(actor), STORED).expect_err("lacks whole input authority");
            assert_eq!(serde_json::to_vec(&refused).unwrap(), denial, "{actor}");
            let projected = rows(Some(actor), STORED).expect("live fallback");
            assert_eq!(projected.materialization, None, "{actor}");
            if actor == "rowwise" {
                assert_eq!(projected.rows, page.rows);
            }
            if actor == "pop" {
                assert!(!projected.complete);
                let live = rows(Some(actor), TRANSFORM).expect("population");
                assert!(!live.complete);
                assert_eq!(live.withheld, BTreeMap::from([("customer".to_owned(), 1)]));
                let regions: Vec<&V> = live.rows.iter().map(|row| &row.values["region"]).collect();
                assert_eq!(regions, [&V::from("south"), &V::from("unknown")]);
                assert_eq!(live.rows[1].values["revenue"], amount("13.5"));
            }
        }
        let manual = NornRefresh { policy: "manual".into(), max_age_ms: None };
        for (transform, expected) in [(STORED, Some(manual)), (TRANSFORM, None)] {
            let plan = get_transform_plan(&host, &scope(), Some("full"), transform, &Mapping).expect("plan");
            assert_eq!(plan.refresh, expected);
        }
        let refused = refresh(Some("full"), TRANSFORM).expect_err("live-only transform");
        assert_refused(&refused, 400, "request.invalid");
    }
}

fn dynamic_marking_definitions(filtered_id: &str) -> Vec<Value> {
    let mut defs = definitions();
    defs.push(artifact(
        "shop.markings",
        "entity",
        json!([]),
        json!({"entityVersion": "2.0", "markings": [{"id": "pii.region", "label": "Region", "severity": "high", "category": "pii.contact", "mask": {"kind": "redacted"}}]}),
    ));
    defs.push(artifact(
        filtered_id,
        "derived",
        json!([{"artifactId": "shop.Customer", "kind": "entity", "version": "0.1.0", "required": true}]),
        json!({"viewVersion": "0.1", "viewId": filtered_id, "inputs": [{"artifactId": "shop.Customer", "kind": "entity", "version": "0.1.0", "alias": "customer"}], "calc": {"kind": "relational", "nodes": {"c": {"op": "scan", "input": "customer"}, "f": {"op": "filter", "input": "c", "predicate": {"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":256},"op":{"kind":"read","path":{"alias":"input","property":"region"}}},{"id":1,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"const","value":{"kind":"text","value":"north"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}}}, "output": "f"}, "outputSchema": {}, "maintenance": "recompute_on_read"}),
    ));
    defs
}

fn host_with_dynamic_region_marking(
    filtered_id: &str,
    secret: &[u8],
) -> (DevHost<NativeEngine>, tempfile::TempDir) {
    let defs = dynamic_marking_definitions(filtered_id);
    let batch = CommitBatch {
        writes: vec![
            put("shop.Customer", "c-north", &[("region", V::from("north"))]),
            put("shop.Order", "o1", &[("amount", amount("10.00"))]),
        ],
        links: vec![link("o1", "c-north")],
        events: vec![
            V::from_json(json!({"type": "observation.recorded", "mapped": [{"objectType": "shop.Customer", "key": "c-north", "propertyProvenance": {"region": {"markings": ["pii.region"]}}}]}))
            .unwrap(),
        ],
        ..crate::cell_fixture::main_batch(physical().key(), CLOCK)
    };
    let (host, directory) = transform_host(&defs, "dynamic-transform-markings-v1", &batch);
    (host.with_pseudonym_secret(Some(secret)), directory)
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn dynamic_row_markings_are_projected_in_transform_rows_and_refuse_filters(generated in 1_u8..10) {
        const FILTERED: &str = "shop.filtered_by_region";
        let secret = [9_u8; 32];
        let (host, _directory) = host_with_dynamic_region_marking(FILTERED, &secret);
        let limit = generated.to_string();
        let p = params(Some(&limit), None);
        let page =
        get_transform_rows(&host, &scope(), Some("full"), TRANSFORM, &p, &Mapping, NOW).expect("projected rows");
        assert_eq!(page.rows[0].values["region"], V::from(REDACTED_TEXT));
        assert!(page.columns.iter().any(|c| c.name == "region" && c.markings.contains(&"pii.region".to_owned())));
        let lineage = full_lineage(&host, &page.rows[0].row_id);
        assert_eq!(lineage.values["region"], V::from(REDACTED_TEXT));
        let refused = get_transform_rows(&host, &scope(), Some("full"), FILTERED, &p, &Mapping, NOW)
            .expect_err("dynamic filter on marked column must refuse");
        assert_refused(&refused, 422, "privacy.marked_column");
        assert!(refused.diagnostics.iter().any(|d| d.code == "question.validation.marked_field"), "{refused:?}");
    }
}

fn remove_north_customer(writer: &mut HostStore<NativeEngine>) {
    writer
        .commit(&CommitBatch {
            links: vec![LinkChange::Remove {
                object_type: "shop.Order".into(),
                link: "customer".into(),
                source: "o1".into(),
                target: "c-north".into(),
                target_type: Some("shop.Customer".into()),
            }],
            ..crate::cell_fixture::main_batch(physical().key(), CLOCK + 900)
        })
        .unwrap();
    let gone = FactWriteRow::Delete {
        object_type: "shop.Customer".into(),
        key: "c-north".into(),
    };
    writer
        .commit(&writes(physical().key(), CLOCK + 1_000, vec![gone]))
        .unwrap();
}

fn stale_materialization_fixture(
    events: &[&str],
) -> (
    DevHost<NativeEngine>,
    HostStore<NativeEngine>,
    tempfile::TempDir,
) {
    const FILTERED: &str = "shop.filtered_by_region";
    let secret = [9_u8; 32];
    let (host, directory) = host_with_dynamic_region_marking(FILTERED, &secret);
    let path = directory.path().join("cell.sqlite");
    let mut writer = HostStore::open(&path, model(), StoreOptions::default()).unwrap();
    writer
        .commit(&CommitBatch {
            writes: vec![
                put("shop.Customer", "c-south", &[("region", V::from("south"))]),
                put("shop.Order", "o2", &[("amount", amount("20.00"))]),
            ],
            links: vec![link("o2", "c-south")],
            events: events
                .iter()
                .map(|kind| V::from_json(json!({"type": kind})).unwrap())
                .collect(),
            ..crate::cell_fixture::main_batch(physical().key(), CLOCK + 500)
        })
        .unwrap();
    let state =
        refresh_transform(&host, &scope(), Some("full"), STORED, &Mapping, NOW).expect("refresh");
    assert!(!state.stale);
    if !events.is_empty() {
        let head = writer.verified_head().unwrap();
        assert!(head.seq > head.commits);
    }
    remove_north_customer(&mut writer);
    (host, writer, directory)
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn materialization_lifecycle_reauthorizes_history_and_fences_old_cursors(generated in 2000_u64..=2200) {
        for events in [&[][..], &["note.one", "note.two", "note.three", "note.four"][..]] {
            let (host, mut writer, _directory) = stale_materialization_fixture(events);
            let read = |actor, limit, after| {
                get_transform_rows(&host, &scope(), Some(actor), STORED, &params(limit, after), &Mapping, NOW)
            };
            let pop = read("pop", None, None).expect("population fallback");
            assert_eq!(pop.materialization, None);
            let page = read("full", Some("1"), None).expect("stale first page");
            assert!(page.materialization.as_ref().is_some_and(|m| m.stale));
            let cursor = page.next_after.as_deref().expect("route-issued stale cursor");
            let second = read("full", Some("1"), Some(cursor)).expect("stale second page");
            for rows in [&page.rows, &second.rows] {
                assert_eq!(rows.len(), 1);
                assert!(!rows[0].values.contains_key("region"), "{rows:?}");
            }
            let _ =
            refresh_transform(&host, &scope(), Some("full"), STORED, &Mapping, NOW).expect("refresh after delete");
            let denied = read("full", Some("1"), Some(cursor)).expect_err("stale cursor must move after refresh");
            assert_refused(&denied, 409, "transform.snapshot_moved");
            writer
                .commit(&CommitBatch {
                    events: vec![V::from_json(json!({"type": "note.recorded"})).unwrap()],
                        ..crate::cell_fixture::main_batch(physical().key(), CLOCK.saturating_add(generated))
            })
                .unwrap();
            let exact = read("full", None, None).expect("exact materialization after unrelated commit");
            assert!(exact.materialization.as_ref().is_some_and(|m| !m.stale));
            let all = exact.rows.iter().all(|r| r.values.contains_key("region"));
            assert!(all, "{:?}", exact.rows);
        }
    }
}
