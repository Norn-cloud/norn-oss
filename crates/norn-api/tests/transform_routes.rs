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
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_api::transform_routes::{
    NornRefresh, TransformRowsParams, get_transform_plan, get_transform_row_lineage,
    get_transform_rows, refresh_transform,
};
use norn_cell::engine::NativeEngine;

use super::governed::GovernedCommit as _;
use norn_cell::{CellStore, CommitBatch, FactWriteRow, LinkChange};
use norn_ir::{Decimal, ObjectTypeDef, RuntimeValue as V};
use norn_kernel::LogicalTime;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const TRANSFORM: &str = "shop.revenue_by_region";
/// The same plan, materialized with a manual refresh (VIEW-MAT-1).
const STORED: &str = "shop.revenue_stored";
const CLOCK: u64 = 1_792_972_800_000;
const NOW: LogicalTime = LogicalTime::from_millis(CLOCK);

fn physical() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}

fn scope() -> ScopeQuery {
    ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    }
}

/// `full` reads everything; `pop` may count customer `c-north` but not read
/// it; `noview` has no grant on the transform; `nocust` none on customers.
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
        if allowed {
            Ok(())
        } else {
            Err(Refusal::invalid("private policy diagnostic"))
        }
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

/// The fixture's types; `shop.RushOrder` extends `shop.Order` and holds no
/// rows, so a scan of orders can read it without any row of it existing.
fn types() -> [Value; 3] {
    [
        json!({"name": "shop.Order", "properties": [
            {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
        ], "links": [{"id": "customer", "target": "shop.Customer",
            "cardinality": {"to": "one", "from": "many"}}]}),
        json!({"name": "shop.Customer", "properties": [{"id": "region", "type": {"kind": "text"}}]}),
        json!({"name": "shop.RushOrder", "extends": "shop.Order", "properties": []}),
    ]
}

fn artifact(id: &str, kind: &str, dependencies: Value, payload: Value) -> Value {
    json!({
        "irVersion": "0.1", "artifactId": id, "kind": kind,
        "namespace": "shop", "name": id, "version": "0.1.0", "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": dependencies,
        "provenance": {"source": "authoring_sdk"}, "payload": payload
    })
}

fn definitions() -> Vec<Value> {
    let [order, customer, rush] = types();
    let pin = |id: &str| json!({"artifactId": id, "kind": "entity", "version": "0.1.0", "required": true});
    let input = |id: &str, alias: &str| json!({"artifactId": id, "kind": "entity", "version": "0.1.0", "alias": alias});
    let mut documents = vec![
        artifact(
            "shop.Order",
            "entity",
            json!([]),
            json!({"entityVersion": "2.0", "objectType": order}),
        ),
        artifact(
            "shop.Customer",
            "entity",
            json!([]),
            json!({"entityVersion": "2.0", "objectType": customer}),
        ),
        artifact(
            "shop.RushOrder",
            "entity",
            json!([pin("shop.Order")]),
            json!({"entityVersion": "2.0", "objectType": rush}),
        ),
        artifact(
            TRANSFORM,
            "derived",
            json!([pin("shop.Order"), pin("shop.Customer")]),
            json!({
                "viewVersion": "0.1", "viewId": TRANSFORM,
                "inputs": [input("shop.Order", "order"), input("shop.Customer", "customer")],
                "calc": {"kind": "relational", "output": "by_region", "nodes": {
                    "order": {"op": "scan", "input": "order"},
                    "customer": {"op": "scan", "input": "customer"},
                    "joined": {"op": "join", "left": "order", "right": "customer",
                        "on": {"link": {"column": "id", "link": "customer"}}, "kind": "left", "prefix": "c_"},
                    "regional": {"op": "project", "input": "joined", "columns": [
                        {"name": "id", "expression": "input.id"},
                        {"name": "region", "expression": "input.c_region ?? \"unknown\""},
                        {"name": "amount", "expression": "input.amount"}]},
                    "by_region": {"op": "aggregate", "input": "regional",
                        "groupBy": [{"column": "region"}],
                        "measures": [{"name": "revenue", "fn": "sum", "column": "amount"}]}
                }},
                "outputSchema": {}, "maintenance": "recompute_on_read"
            }),
        ),
    ];
    let mut stored = documents.last().expect("transform").clone();
    stored["artifactId"] = json!(STORED);
    stored["name"] = json!(STORED);
    stored["payload"]["viewId"] = json!(STORED);
    stored["payload"]["maintenance"] = json!("materialized");
    stored["payload"]["refresh"] = json!({"policy": "manual"});
    documents.push(stored);
    documents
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

fn host() -> (DevHost<NativeEngine>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let objects: Vec<ObjectTypeDef> = types()
        .into_iter()
        .map(|value| serde_json::from_value(value).unwrap())
        .collect();
    let model = norn_cell::Model::from_definitions(&objects, &[]).unwrap();
    let key = physical().key();
    let amount = |text: &str| V::from(Decimal::parse(text).unwrap());
    {
        let mut store =
            CellStore::open(&path, model.clone(), norn_cell::StoreOptions::default()).unwrap();
        store
            .install_definitions(
                model.clone(),
                crate::cell_fixture::retained(
                    serde_json::to_string(&definitions()).unwrap(),
                    "synthetic-transform-v1",
                    CLOCK,
                ),
                Some(0),
                &key,
            )
            .unwrap();
        store
            .commit(&CommitBatch {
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
                ..crate::cell_fixture::main_batch(key, CLOCK)
            })
            .unwrap();
    }
    let store = CellStore::open(&path, model, norn_cell::StoreOptions::default()).unwrap();
    let host = DevHost::from_store(store, physical(), |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy);
    (host, directory)
}

/// an id created as `shop.RushOrder`, then deleted. Its
/// recreation as another type is refused by the kernel (`IdentityReuse`), so
/// a live row of another type is the out-of-type case; `/lineage/{version}`
/// resolves the requested type's own snapshot, and every request, through
/// the subtype or its base, is the uniform 404 (no mapping lineage), never a
/// host failure.
#[test]
fn lineage_at_a_recreated_sibling_is_the_uniform_404() {
    let (host, directory) = host();
    drop(host);
    let objects: Vec<ObjectTypeDef> = types()
        .into_iter()
        .map(|value| serde_json::from_value(value).unwrap())
        .collect();
    let model = norn_cell::Model::from_definitions(&objects, &[]).unwrap();
    let path = directory.path().join("cell.sqlite");
    let mut store = CellStore::open(&path, model, norn_cell::StoreOptions::default()).unwrap();
    let amount = V::from(Decimal::parse("5.00").unwrap());
    let rows = [
        put("shop.RushOrder", "o9", &[("amount", amount.clone())]),
        FactWriteRow::Delete {
            object_type: "shop.RushOrder".into(),
            key: "o9".into(),
        },
    ];
    let mut commit = |tick: u64, row: FactWriteRow| {
        store.commit(&crate::cell_fixture::writes(
            physical().key(),
            CLOCK.saturating_add(tick),
            vec![row],
        ))
    };
    for (tick, row) in (1_u64..).zip(rows) {
        commit(tick, row).unwrap();
    }
    let reused = commit(3, put("shop.Order", "o9", &[("amount", amount)]))
        .expect_err("an identity is never reused as another type");
    assert!(
        format!("{reused:?}").contains("IdentityReuse"),
        "{reused:?}"
    );
    let host = DevHost::from_store(store, physical(), |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy);
    let absent = norn_api::object_review::get_object_lineage_at(
        &host,
        &scope(),
        Some("full"),
        ("shop.Order", "o404", 1),
        &Mapping,
    )
    .expect_err("absent");
    assert_eq!(absent.status, 404, "{absent:?}");
    for object_type in ["shop.RushOrder", "shop.Order"] {
        for version in [1, 2, 3] {
            let refusal = norn_api::object_review::get_object_lineage_at(
                &host,
                &scope(),
                Some("full"),
                (object_type, "o9", version),
                &Mapping,
            )
            .expect_err("no mapping lineage");
            assert_eq!(
                serde_json::to_string(&refusal).unwrap(),
                serde_json::to_string(&absent).unwrap(),
                "{object_type} v{version}"
            );
        }
    }
}

fn params(limit: Option<&str>, after: Option<&str>) -> TransformRowsParams {
    TransformRowsParams {
        limit: limit.map(str::to_owned),
        after: after.map(str::to_owned),
    }
}

#[test]
fn rows_page_with_lineage_under_the_installed_plan() {
    let (host, _directory) = host();
    let page = get_transform_rows(
        &host,
        &scope(),
        Some("full"),
        TRANSFORM,
        &params(None, None),
        &Mapping,
        NOW,
    )
    .expect("rows");
    assert!(page.complete);
    assert_eq!(page.grain, ["region"]);
    assert_eq!(page.total_rows, 3);
    let regions: Vec<&V> = page.rows.iter().map(|row| &row.values["region"]).collect();
    assert_eq!(
        regions,
        [&V::from("north"), &V::from("south"), &V::from("unknown")]
    );
    assert_eq!(
        page.rows[0].values["revenue"],
        V::from(Decimal::parse("12.5").unwrap())
    );
    assert_eq!(page.rows[0].member_count, 3);
    let revenue = page
        .columns
        .iter()
        .find(|c| c.name == "revenue")
        .expect("column");
    assert_eq!(revenue.additivity, "additive");
    assert_eq!(revenue.origins[0].property, "amount");

    let first = get_transform_rows(
        &host,
        &scope(),
        Some("full"),
        TRANSFORM,
        &params(Some("1"), None),
        &Mapping,
        NOW,
    )
    .expect("first page");
    let cursor = first.next_after.as_deref().expect("more rows");
    let second = get_transform_rows(
        &host,
        &scope(),
        Some("full"),
        TRANSFORM,
        &params(Some("2"), Some(cursor)),
        &Mapping,
        NOW,
    )
    .expect("second page");
    assert_eq!(second.rows.len(), 2);
    assert_eq!(second.next_after, None);
    let forged = get_transform_rows(
        &host,
        &scope(),
        Some("full"),
        TRANSFORM,
        &params(None, Some("0:nope")),
        &Mapping,
        NOW,
    )
    .expect_err("a cursor from another snapshot");
    assert_eq!(forged.code, "transform.snapshot_moved");

    let lineage = get_transform_row_lineage(
        &host,
        &scope(),
        Some("full"),
        TRANSFORM,
        &page.rows[0].row_id,
        &Mapping,
        NOW,
    )
    .expect("lineage");
    let members: Vec<(&str, &str)> = lineage
        .members
        .iter()
        .map(|m| (m.input.as_str(), m.id.as_str()))
        .collect();
    assert_eq!(
        members,
        [("customer", "c-north"), ("order", "o1"), ("order", "o2")]
    );

    let plan =
        get_transform_plan(&host, &scope(), Some("full"), TRANSFORM, &Mapping).expect("plan");
    let ops: Vec<&str> = plan.nodes.iter().map(|node| node.op.as_str()).collect();
    assert_eq!(ops.last(), Some(&"aggregate"));
    assert_eq!(plan.output, "by_region");
    assert_eq!(plan.inputs.len(), 2);
}

#[test]
fn sql_compiles_against_the_installed_definitions_and_never_runs() {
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
    assert_eq!(
        plan.nodes.last().map(|node| node.op.as_str()),
        Some("aggregate")
    );
    let refused = compile("SELECT o.amount AS amount FROM \"shop.Order\" o ORDER BY o.amount");
    assert!(!refused.admitted);
    assert_eq!(
        refused.diagnostics[0].code,
        "derived.validation.sql_unsupported"
    );
    assert!(refused.artifact.is_none());
}

#[test]
fn transform_capability_matrix_covers_read_and_refresh() {
    let (host, _directory) = host();
    let rows = |actor, transform| {
        get_transform_rows(
            &host,
            &scope(),
            actor,
            transform,
            &params(None, None),
            &Mapping,
            NOW,
        )
    };
    let refresh =
        |actor, transform| refresh_transform(&host, &scope(), actor, transform, &Mapping, NOW);
    let denied = rows(None, TRANSFORM).expect_err("anonymous");
    assert_eq!(denied.status, 403);
    let denial = serde_json::to_vec(&denied).unwrap();
    for (actor, transform) in [
        (None, TRANSFORM),
        (None, STORED),
        (Some("noview"), TRANSFORM),
        (Some("nocust"), TRANSFORM),
        (Some("nocust"), STORED),
    ] {
        let refused = rows(actor, transform).expect_err("denied");
        assert_eq!(serde_json::to_vec(&refused).unwrap(), denial);
    }
    assert!(
        rows(Some("noview"), STORED).is_ok(),
        "a grant on a sibling view still serves"
    );
    let missing = rows(Some("full"), "shop.absent").expect_err("undeclared");
    assert_eq!(
        (missing.status, missing.code.as_str()),
        (404, "transform.not_found")
    );

    assert_eq!(
        rows(Some("full"), STORED)
            .expect("live before refresh")
            .materialization,
        None
    );
    let refused = refresh(Some("pop"), STORED).expect_err("population only");
    assert_eq!(serde_json::to_vec(&refused).unwrap(), denial);
    let state = refresh(Some("full"), STORED).expect("refreshed");
    assert!(!state.stale);
    assert_eq!(state.refreshed_at_ms, CLOCK);
    let page = rows(Some("full"), STORED).expect("stored rows");
    assert_eq!(page.materialization.as_ref(), Some(&state));
    assert_eq!(page.commits, state.frontier);
    assert_eq!(
        page.rows,
        rows(Some("full"), TRANSFORM).expect("live rows").rows
    );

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
            assert_eq!(
                live.rows[1].values["revenue"],
                V::from(Decimal::parse("13.5").unwrap())
            );
        }
    }

    for (transform, expected) in [
        (
            STORED,
            Some(NornRefresh {
                policy: "manual".into(),
                max_age_ms: None,
            }),
        ),
        (TRANSFORM, None),
    ] {
        let plan =
            get_transform_plan(&host, &scope(), Some("full"), transform, &Mapping).expect("plan");
        assert_eq!(plan.refresh, expected);
    }
    let refused = refresh(Some("full"), TRANSFORM).expect_err("live-only transform");
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (400, "request.invalid")
    );
}

fn dynamic_marking_definitions(filtered_id: &str) -> Vec<Value> {
    let mut defs = definitions();
    defs.push(artifact(
        "shop.markings",
        "entity",
        json!([]),
        json!({
            "entityVersion": "2.0",
            "markings": [{
                "id": "pii.region", "label": "Region", "severity": "high",
                "category": "pii.contact", "mask": {"kind": "redacted"}
            }]
        }),
    ));
    defs.push(artifact(
        filtered_id,
        "derived",
        json!([{"artifactId": "shop.Customer", "kind": "entity", "version": "0.1.0", "required": true}]),
        json!({
            "viewVersion": "0.1", "viewId": filtered_id,
            "inputs": [{"artifactId": "shop.Customer", "kind": "entity", "version": "0.1.0", "alias": "customer"}],
            "calc": {
                "kind": "relational",
                "nodes": {
                    "c": {"op": "scan", "input": "customer"},
                    "f": {"op": "filter", "input": "c", "predicate": "input.region == 'north'"}
                },
                "output": "f"
            },
            "outputSchema": {}, "maintenance": "recompute_on_read"
        }),
    ));
    defs
}

fn host_with_dynamic_region_marking(
    filtered_id: &str,
    secret: &[u8],
) -> (DevHost<NativeEngine>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let objects: Vec<ObjectTypeDef> = types()
        .into_iter()
        .map(|value| serde_json::from_value(value).unwrap())
        .collect();
    let model = norn_cell::Model::from_definitions(&objects, &[]).unwrap();
    let key = physical().key();
    let defs = dynamic_marking_definitions(filtered_id);
    {
        let mut store =
            CellStore::open(&path, model.clone(), norn_cell::StoreOptions::default()).unwrap();
        store
            .install_definitions(
                model.clone(),
                crate::cell_fixture::retained(
                    serde_json::to_string(&defs).unwrap(),
                    "dynamic-transform-markings-v1",
                    CLOCK,
                ),
                Some(0),
                &key,
            )
            .unwrap();
        store
            .commit(&CommitBatch {
                writes: vec![
                    put("shop.Customer", "c-north", &[("region", V::from("north"))]),
                    put(
                        "shop.Order",
                        "o1",
                        &[("amount", V::from(Decimal::parse("10.00").unwrap()))],
                    ),
                ],
                links: vec![link("o1", "c-north")],
                events: vec![
                    V::from_json(json!({
                        "type": "observation.recorded",
                        "mapped": [{
                            "objectType": "shop.Customer",
                            "key": "c-north",
                            "propertyProvenance": {"region": {"markings": ["pii.region"]}}
                        }]
                    }))
                    .unwrap(),
                ],
                ..crate::cell_fixture::main_batch(key, CLOCK)
            })
            .unwrap();
    }
    let store = CellStore::open(&path, model, norn_cell::StoreOptions::default()).unwrap();
    let host = DevHost::from_store(store, physical(), |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy)
        .with_pseudonym_secret(Some(secret));
    (host, directory)
}

#[test]
fn dynamic_row_markings_are_projected_in_transform_rows_and_refuse_filters() {
    const FILTERED: &str = "shop.filtered_by_region";
    let secret = [9_u8; 32];
    let (host, _directory) = host_with_dynamic_region_marking(FILTERED, &secret);

    let page = get_transform_rows(
        &host,
        &scope(),
        Some("full"),
        TRANSFORM,
        &params(None, None),
        &Mapping,
        NOW,
    )
    .expect("projected rows");
    assert_eq!(
        page.rows[0].values["region"],
        V::from(norn_api::privacy::REDACTED_TEXT)
    );
    assert!(
        page.columns
            .iter()
            .any(|c| c.name == "region" && c.markings.contains(&"pii.region".to_owned()))
    );
    let lineage = get_transform_row_lineage(
        &host,
        &scope(),
        Some("full"),
        TRANSFORM,
        &page.rows[0].row_id,
        &Mapping,
        NOW,
    )
    .expect("lineage");
    assert_eq!(
        lineage.values["region"],
        V::from(norn_api::privacy::REDACTED_TEXT)
    );

    let refused = get_transform_rows(
        &host,
        &scope(),
        Some("full"),
        FILTERED,
        &params(None, None),
        &Mapping,
        NOW,
    )
    .expect_err("dynamic filter on marked column must refuse");
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (422, "privacy.marked_column")
    );
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|d| d.code == "question.validation.marked_field"),
        "{refused:?}"
    );
}

fn remove_north_customer(writer: &mut CellStore<NativeEngine>) {
    // Unlink first in a writes-free commit so live link IFC does not see the
    // marked customer's write lineage, then delete the unreferenced customer.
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
    writer
        .commit(&crate::cell_fixture::writes(
            physical().key(),
            CLOCK + 1_000,
            vec![FactWriteRow::Delete {
                object_type: "shop.Customer".into(),
                key: "c-north".into(),
            }],
        ))
        .unwrap();
}

fn stale_materialization_fixture(
    events: &[&str],
) -> (
    DevHost<NativeEngine>,
    CellStore<NativeEngine>,
    tempfile::TempDir,
) {
    const FILTERED: &str = "shop.filtered_by_region";
    let secret = [9_u8; 32];
    let (host, directory) = host_with_dynamic_region_marking(FILTERED, &secret);
    let objects: Vec<ObjectTypeDef> = types()
        .into_iter()
        .map(|value| serde_json::from_value(value).unwrap())
        .collect();
    let model = norn_cell::Model::from_definitions(&objects, &[]).unwrap();
    let mut writer = CellStore::open(
        &directory.path().join("cell.sqlite"),
        model,
        norn_cell::StoreOptions::default(),
    )
    .unwrap();
    // Add a second unmarked region so the materialized transform paginates and
    // mints a real route cursor.
    writer
        .commit(&CommitBatch {
            writes: vec![
                put("shop.Customer", "c-south", &[("region", V::from("south"))]),
                put(
                    "shop.Order",
                    "o2",
                    &[("amount", V::from(Decimal::parse("20.00").unwrap()))],
                ),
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
    // Delete c-north so live `property_marking_summary` is empty while the
    // cached `STORED` materialization is stale and still holds the old value.
    remove_north_customer(&mut writer);
    (host, writer, directory)
}

/// Event sequence and commit sequence can diverge. In either case the
/// retained cache needs historical authority until a refresh installs a new pin.
#[test]
fn materialization_lifecycle_reauthorizes_history_and_fences_old_cursors() {
    for events in [
        &[][..],
        &["note.one", "note.two", "note.three", "note.four"][..],
    ] {
        let (host, mut writer, _directory) = stale_materialization_fixture(events);
        let read = |actor, limit, after| {
            get_transform_rows(
                &host,
                &scope(),
                Some(actor),
                STORED,
                &params(limit, after),
                &Mapping,
                NOW,
            )
        };
        let pop = read("pop", None, None).expect("population fallback");
        assert_eq!(pop.materialization, None);

        let page = read("full", Some("1"), None).expect("stale first page");
        assert!(page.materialization.as_ref().is_some_and(|m| m.stale));
        let cursor = page
            .next_after
            .as_deref()
            .expect("route-issued stale cursor");
        let second = read("full", Some("1"), Some(cursor)).expect("stale second page");
        for rows in [&page.rows, &second.rows] {
            assert_eq!(rows.len(), 1);
            assert!(!rows[0].values.contains_key("region"), "{rows:?}");
        }
        let _ = refresh_transform(&host, &scope(), Some("full"), STORED, &Mapping, NOW)
            .expect("refresh after delete");
        let denied = read("full", Some("1"), Some(cursor))
            .expect_err("stale cursor must move after refresh");
        assert_eq!(
            (denied.status, denied.code.as_str()),
            (409, "transform.snapshot_moved")
        );
        writer
            .commit(&CommitBatch {
                events: vec![V::from_json(json!({"type": "note.recorded"})).unwrap()],
                ..crate::cell_fixture::main_batch(physical().key(), CLOCK + 2_000)
            })
            .unwrap();
        let exact = read("full", None, None).expect("exact materialization after unrelated commit");
        assert!(exact.materialization.as_ref().is_some_and(|m| !m.stale));
        assert!(
            exact
                .rows
                .iter()
                .all(|row| row.values.contains_key("region")),
            "{:?}",
            exact.rows
        );
    }
}
