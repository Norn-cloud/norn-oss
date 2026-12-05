//! Correspondence to verification/definition-catalog-v1/SPEC.md.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "catalog assertions"
)]

use crate::{
    checker_fixture::{assert_code, check_set},
    ir_fixture as ir,
};
use norn_checker::definition_catalog::project;
use norn_checker::entity_scopes::ScopedView;
use norn_checker::{EntityArtifactSetContext, check_artifact_set, resolve_artifact_set};
use norn_ir::definition_catalog::{
    DefinitionCatalog, DependencyVia, LawBinding, MapRule, Member, MemberRef, TypeKind, WriteVia,
};
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use norn_testkit::{expect_test::expect, hegel};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const ORDER: &str = "ir/legacy-core/commerce.SalesOrder.entity.json";
const INVOICE: &str = "ir/commerce-sales-order-submit-invoice.action.json";
const ORDER_ID: &str = "commerce.SalesOrder.entity";
const INVOICE_ID: &str = "commerce.sales_order.submit_invoice.action";

fn read_json(path: &str) -> Value {
    crate::core_preservation_fixtures::read_json(
        &crate::core_preservation_fixtures::repo_root()
            .join("fixtures")
            .join(path),
    )
}

fn envelope(value: Value) -> ArtifactEnvelope {
    serde_json::from_value(value).expect("envelope decodes")
}

fn catalog(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> DefinitionCatalog {
    resolve_artifact_set(artifacts, base).expect("set resolves");
    project(artifacts, base, &BTreeSet::new()).expect("catalog projects")
}

fn admitted_catalog(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> DefinitionCatalog {
    assert_eq!(check_set(artifacts, base), []);
    catalog(artifacts, base)
}

fn sales_order() -> ArtifactEnvelope {
    envelope(read_json(ORDER))
}
fn submit_invoice() -> ArtifactEnvelope {
    envelope(read_json(INVOICE))
}

fn pin(at: &MemberRef) -> String {
    format!("{}@{} {}", at.artifact_id, at.version, at.member.id())
}

fn writes(catalog: &DefinitionCatalog) -> String {
    let mut rows: Vec<_> = catalog
        .writes
        .iter()
        .map(|row| {
            assert!(catalog.contains(&row.target), "{row:?}");
            format!(
                "{} {:?} {}",
                row.writer.artifact_id,
                row.via,
                pin(&row.target)
            )
        })
        .collect();
    rows.sort();
    rows.join("\n")
}

#[test]
fn types_properties_links_and_transitions_bind_their_declaring_artifact() {
    let catalog = catalog(&[sales_order()], &[]);
    let artifact = catalog.artifact(ORDER_ID, "0.1.0").expect("order pin");
    assert!(artifact.candidate);
    assert_eq!(artifact.sha256.len(), 64);
    assert!(artifact.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let order = &catalog.types[0];
    assert_eq!(
        pin(&order.at),
        "commerce.SalesOrder.entity@0.1.0 type:commerce.SalesOrder"
    );
    assert_eq!(order.kind, TypeKind::ObjectType);
    assert_eq!(order.implements, ["core.Order"]);
    let status = catalog
        .properties
        .iter()
        .find(|row| row.at.member.id() == "property:commerce.SalesOrder#status")
        .expect("status");
    let lifecycle = status.lifecycle.as_ref().expect("lifecycle");
    assert_eq!(
        lifecycle.states,
        [
            "draft",
            "submitted",
            "on_hold",
            "approved",
            "invoiced",
            "completed",
            "cancelled"
        ]
    );
    assert_eq!(lifecycle.initial, ["draft"]);
    assert!(!status.computed);
    for (state, present) in [("invoiced", true), ("shipped", false)] {
        assert_eq!(
            catalog.contains(&MemberRef {
                artifact_id: ORDER_ID.into(),
                version: "0.1.0".into(),
                member: Member::State {
                    type_name: "commerce.SalesOrder".into(),
                    lifecycle: "status".into(),
                    state: state.into()
                }
            }),
            present,
            "{state}"
        );
    }
    let invoice = catalog
        .transitions
        .iter()
        .find(|row| {
            pin(&row.at)
                == "commerce.SalesOrder.entity@0.1.0 transition:commerce.SalesOrder#status/invoice"
        })
        .expect("invoice transition");
    assert_eq!(invoice.from, ["approved"]);
    assert_eq!(invoice.to, "invoiced");
    assert_eq!(catalog.transitions.len(), 7);
    assert!(
        catalog
            .links
            .iter()
            .any(|row| row.at.member.id() == "link:commerce.SalesOrder#lines"
                && row.target == "commerce.SalesOrderLine")
    );
}

#[test]
fn authored_writes_dependencies_and_installed_members() {
    let mut action = read_json(INVOICE);
    action["dependencies"] = json!([ir::dependency(ORDER_ID, "entity", "0.1.0")]);
    let pack = envelope(
        ir::Envelope::draft(
            "commerce.invoicing.pack",
            "business_pack",
            "commerce",
            "Invoicing",
            "0.1.0",
        )
        .scoped(ir::demo_scope())
        .payload(json!({
            "packId":"commerce.invoicing", "packVersion":"0.1.0", "packKind":"composition",
            "artifacts":[{"artifactId":INVOICE_ID,"kind":"action","version":"0.1.0"}]
        })),
    );
    for (projected, candidate, direct_pin) in [
        (
            catalog(&[sales_order(), submit_invoice()], &[]),
            true,
            false,
        ),
        (catalog(&[envelope(action)], &[sales_order()]), false, true),
        (
            catalog(&[pack], &[submit_invoice(), sales_order()]),
            false,
            false,
        ),
    ] {
        expect!["commerce.sales_order.submit_invoice.action FireTransition commerce.SalesOrder.entity@0.1.0 transition:commerce.SalesOrder#status/invoice"]
            .assert_eq(&writes(&projected));
        assert_eq!(
            projected
                .artifact(ORDER_ID, "0.1.0")
                .expect("order pin")
                .candidate,
            candidate
        );
        if direct_pin {
            assert_eq!(projected.depends_on.len(), 1);
            let dependency = &projected.depends_on[0];
            assert_eq!(dependency.from.artifact_id, INVOICE_ID);
            assert_eq!(dependency.from.version, "0.1.0");
            assert_eq!(dependency.to.artifact_id, ORDER_ID);
            assert_eq!(dependency.to.version, "0.1.0");
            assert_eq!(dependency.via, DependencyVia::Dependency);
        }
    }
}

#[test]
fn decide_graph_writes_only_declared_members_from_candidate_and_installed_types() {
    let order = envelope(read_json(
        "ir/entity-v2/artifact-set/commerce-purchase-order.entity.json",
    ));
    let rule = envelope(read_json(
        "rule-ir-v2/valid/purchase-order-approval.rule.json",
    ));
    for projected in [
        catalog(&[order.clone(), rule.clone()], &[]),
        catalog(std::slice::from_ref(&rule), &[order]),
    ] {
        for row in &projected.writes {
            assert_eq!(row.writer.artifact_id, rule.artifact_id);
        }
        let targets = writes(&projected).replace(&format!("{} ", rule.artifact_id), "");
        expect![[r"
            FactObject commerce.PurchaseOrder.entity@0.1.0 type:commerce.PurchaseOrder
            FactTransition commerce.PurchaseOrder.entity@0.1.0 transition:commerce.PurchaseOrder#status/approve
            FactTransition commerce.PurchaseOrder.entity@0.1.0 transition:commerce.PurchaseOrder#status/submit"]].assert_eq(&targets);
    }
}

fn example_mapping() -> ArtifactEnvelope {
    envelope(
        ir::Envelope::draft(
            "erpnext.sales_order.mapping",
            "mapping",
            "erpnext",
            "Sales orders",
            "0.1.0",
        )
        .authored(None)
        .payload(json!({
            "format": "norn.mapping/1",
            "source": {
                "schemaId": "erpnext.schema",
                "version": "0.1.0",
                "sha256": "a".repeat(64)
            },
            "interfaces": ["core.Order.interface"],
            "maps": [{
                "id": "sales_order",
                "source": { "dataset": "Sales Order" },
                "target": {
                    "entity": "commerce.SalesOrder.entity",
                    "interface": "core.Order.interface"
                },
                "subject": "input.name",
                "sourceRecord": "input.name",
                "properties": [{ "property": "total_amount", "value": "input.grand_total" }],
                "links": [{ "link": "counterparty", "key": "input.customer" }],
                "lifecycles": [{ "property": "status", "state": "input.status" }],
                "gaps": [{ "member": "amended_from", "reason": "deferred" }]
            }]
        })),
    )
}

#[test]
fn a_mapping_observes_members_and_declares_gaps() {
    let catalog = catalog(&[sales_order(), example_mapping()], &[]);
    let mut rows: Vec<_> = catalog
        .mappings
        .iter()
        .map(|row| {
            assert_eq!(row.map.member.id(), "map:sales_order");
            assert_eq!(row.dataset, "Sales Order");
            format!("{} {:?}", pin(&row.target), row.rule)
        })
        .collect();
    rows.sort();
    expect![[r"
        commerce.SalesOrder.entity@0.1.0 link:commerce.SalesOrder#amended_from Gap { reason: Deferred }
        commerce.SalesOrder.entity@0.1.0 link:commerce.SalesOrder#counterparty Link
        commerce.SalesOrder.entity@0.1.0 property:commerce.SalesOrder#status Lifecycle
        commerce.SalesOrder.entity@0.1.0 property:commerce.SalesOrder#total_amount Property
        commerce.SalesOrder.entity@0.1.0 type:commerce.SalesOrder Object"]].assert_eq(&rows.join("\n"));
    assert_eq!(catalog.writes, []);
}

fn law_fixtures(name: &str) -> Vec<Value> {
    serde_json::from_value(read_json(&format!("law-ir/{name}.json"))).expect("artifact list")
}

#[test]
fn laws_bind_their_subject_and_response() {
    let artifacts: Vec<_> = law_fixtures("entities")
        .into_iter()
        .chain(law_fixtures("laws"))
        .map(envelope)
        .collect();
    let projected = catalog(&artifacts, &[]);
    assert_eq!(projected.laws.len(), 5);
    for row in &projected.laws {
        if row.at.artifact_id == "erpnext.invariant_identity.law" {
            assert!(projected.contains(&row.subject));
            assert_eq!(
                pin(&row.subject),
                "erpnext.PurchaseOrder.entity@0.1.0 type:erpnext.PurchaseOrder"
            );
            assert_eq!(
                row.binds,
                Some(LawBinding::Invariant {
                    owner: row.subject.clone(),
                    invariant: "amount_frozen".into()
                })
            );
        } else {
            assert!(row.binds.is_none(), "{row:?}");
        }
    }
    assert!(
        projected
            .laws
            .iter()
            .any(|row| row.at.artifact_id == "erpnext.invariant_identity.law")
    );
}

#[test]
fn the_projection_is_deterministic_and_order_independent() {
    let forward = catalog(&[sales_order(), submit_invoice()], &[]);
    let reverse = catalog(&[submit_invoice(), sales_order()], &[]);
    assert_eq!(forward, reverse);
    let bytes = serde_json::to_string(&forward).expect("catalog serializes");
    assert!(bytes.starts_with(r#"{"format":"norn.catalog/1","#));
    let round_trip: DefinitionCatalog = serde_json::from_str(&bytes).expect("catalog decodes");
    assert_eq!(round_trip, forward);
}

fn entity(id: &str, payload: &Value) -> ArtifactEnvelope {
    let namespace = if id.starts_with("test.") {
        "test"
    } else {
        "shop"
    };
    envelope(ir::Envelope::draft(id, "entity", namespace, id, "1.0.0").payload(payload.clone()))
}

fn toy_mapping(maps: &Value) -> ArtifactEnvelope {
    envelope(ir::Envelope::draft("shop.orders.mapping", "mapping", "shop", "orders", "1.0.0").payload(json!({
            "format": "norn.mapping/1",
            "source": { "schemaId": "shop.source", "version": "1.0.0", "sha256": "a".repeat(64) },
            "interfaces": ["shop.Order.entity"],
            "maps": maps
        })))
}

#[test]
fn mapping_members_preserve_empty_maps_and_extension_ownership() {
    let order = entity(
        "shop.Order.entity",
        &ir::entity(ir::object_type(
            "shop.Order",
            json!([ir::primitive_property("id", "text")]),
        )),
    );
    let extension = entity(
        "acme.Order.extension",
        &ir::entity_extension(json!({
            "namespace":"acme", "target":"shop.Order", "properties":[ir::primitive_property("acme_tier", "text")]
        })),
    );
    let mut map = json!({
        "id":"order", "source":{"dataset":"orders"}, "target":{"entity":"shop.Order.entity","interface":"shop.Order.entity"},
        "subject":"input.id", "sourceRecord":"input.id"
    });
    let empty = catalog(&[order.clone(), toy_mapping(&json!([map]))], &[]);
    assert!(empty.contains(&MemberRef {
        artifact_id: "shop.orders.mapping".into(),
        version: "1.0.0".into(),
        member: Member::ObjectMap {
            map: "order".into()
        }
    }));
    map["properties"] = json!([{"property":"acme_tier","value":"input.tier"}]);
    let projected = catalog(&[order, extension, toy_mapping(&json!([map]))], &[]);
    let tier = projected
        .mappings
        .iter()
        .find(|row| row.rule == MapRule::Property {})
        .expect("extension property");
    assert_eq!(tier.target.artifact_id, "acme.Order.extension");
    assert!(projected.contains(&tier.target));
    assert_facets(&projected);
}

fn assert_facets(catalog: &DefinitionCatalog) {
    assert!(
        catalog
            .facets
            .iter()
            .all(|row| catalog.contains(&row.concept) && catalog.contains(&row.member))
    );
}

fn order_row_fixture() -> [ArtifactEnvelope; 2] {
    let parent = entity(
        "shop.Order.entity",
        &ir::entity(json!({
            "name": "shop.Order",
            "properties": [ir::primitive_property("id", "text")],
            "links": [ir::link("lines", "shop.OrderLine", "many", "one")],
            "ownedCollections": [{ "id": "lines", "childType": "shop.OrderLine",
                "rowIdProperty": "row_id", "orderingKey": "idx",
                "cascadeOnParentDelete": true, "maxRows": 20 }]
        })),
    );
    let child = entity(
        "shop.OrderLine.entity",
        &ir::entity(ir::object_type(
            "shop.OrderLine",
            json!([
                ir::primitive_property("row_id", "text"),
                ir::primitive_property("idx", "integer")
            ]),
        )),
    );
    [parent, child]
}

fn edit_order_rows(action_id: &str, object_kind: &str) -> ArtifactEnvelope {
    let opaque = json!({ "type": ["null", "boolean", "number", "string", "array", "object"] });
    let input = ir::closed_schema(
        json!({
            "id": { "type": "string" },
            "values": opaque,
            "rows": { "type": "array", "items": opaque },
            "version": { "type": "string" }
        }),
        &["id", "values", "rows", "version"],
    );
    let writes: Vec<_> = [
        (object_kind, "created"),
        (object_kind, "modified"),
        ("shop.OrderLine", "created"),
        ("shop.OrderLine", "modified"),
        ("shop.OrderLine", "deleted"),
    ]
    .into_iter()
    .map(|(kind, change)| json!({ "entityKind": kind, "change": change }))
    .collect();
    let payload = json!({
        "actionId": action_id, "scopeRequired": ["orgId"], "idempotent": false, "ledgered": false,
        "inputSchema": input, "outputSchema": ir::empty_schema(), "writes": writes,
        "effectProgram": {
            "kind": "mutate_parent_with_rows", "objectIdField": "id",
            "objectKind": object_kind, "entityArtifactId": format!("{object_kind}.entity"),
            "entityArtifactVersion": "1.0.0", "parentValuesField": "values",
            "rowOpsField": "rows", "parentVersionField": "version",
            "collections": [{ "id": "lines" }]
        }
    });
    envelope(
        ir::Envelope::draft(
            &format!("{action_id}.action"),
            "action",
            "shop",
            "edit",
            "1.0.0",
        )
        .depending_on(json!([ir::dependency(
            "shop.OrderLine.entity",
            "entity",
            "1.0.0"
        )]))
        .payload(payload),
    )
}

#[test]
fn row_mutations_project_installed_and_local_child_types_through_inheritance() {
    for (action, subject) in [
        ("shop.edit_order", "shop.Order"),
        ("shop.edit_rush", "shop.RushOrder"),
    ] {
        for installed_child in [false, true] {
            let [parent, child] = order_row_fixture();
            let (mut candidates, base) = if installed_child {
                (vec![parent], vec![child])
            } else {
                (vec![parent, child], vec![])
            };
            if subject == "shop.RushOrder" {
                candidates.push(entity(
                    "shop.RushOrder.entity",
                    &ir::entity(json!({"name":subject,"extends":"shop.Order","properties":[]})),
                ));
            }
            candidates.push(edit_order_rows(action, subject));
            let projected = admitted_catalog(&candidates, &base);
            assert_eq!(
                projected
                    .artifact("shop.OrderLine.entity", "1.0.0")
                    .expect("child")
                    .candidate,
                !installed_child
            );
            let actual: Vec<_> = projected
                .writes
                .iter()
                .map(|row| {
                    assert_eq!(row.via, WriteVia::MutateRows);
                    pin(&row.target)
                })
                .collect();
            let mut expected = [
                format!("{subject}.entity@1.0.0 type:{subject}"),
                "shop.OrderLine.entity@1.0.0 type:shop.OrderLine".into(),
            ];
            expected.sort();
            assert_eq!(actual, expected);
        }
    }
}

fn request_types() -> [ArtifactEnvelope; 2] {
    let parent = entity(
        "shop.Request.entity",
        &ir::entity(json!({
            "name": "shop.Request",
            "properties": [{ "id": "status", "type": ir::enum_type(&["open", "approved"]), "default": "open" }],
            "lifecycles": [ir::lifecycle("status", &["open"], &["approved"], json!([ir::transition("approve", &["open"], "approved")]))]
        })),
    );
    let child = entity(
        "shop.RushRequest.entity",
        &ir::entity(json!({
            "name": "shop.RushRequest", "extends": "shop.Request", "properties": []
        })),
    );
    [parent, child]
}

#[test]
fn a_law_on_an_inherited_transition_binds_the_declaring_supertype() {
    let [parent, child] = request_types();
    let mut law = law_fixtures("laws").remove(0);
    law["dependencies"] = json!([ir::dependency("shop.RushRequest.entity", "entity", "1.0.0")]);
    law["payload"]["scope"]["objectTypes"] = json!(["shop.RushRequest"]);
    law["payload"]["subject"] = json!("shop.RushRequest");
    law["payload"]["response"] = json!({
        "kind": "transition", "objectType": "shop.RushRequest",
        "property": "status", "transitionId": "approve"
    });
    let artifacts = [parent, child, envelope(law)];
    let catalog = admitted_catalog(&artifacts, &[]);
    let Some(LawBinding::Transition { target }) = &catalog.laws[0].binds else {
        panic!("the law binds a transition");
    };
    assert_eq!(target.artifact_id, "shop.Request.entity");
    assert!(catalog.contains(target));
}

#[test]
fn writes_and_mappings_of_inherited_members_bind_the_declaring_supertype() {
    let [parent, child] = request_types();
    let contract = entity(
        "shop.RequestScope.interface",
        &ir::interface(ir::object_type("shop.RequestScope", json!([]))),
    );
    let mut child = serde_json::to_value(child).expect("child");
    child["payload"]["objectType"]["implements"] = json!(["shop.RequestScope"]);
    let child = envelope(child);
    let action = approve_action(
        "shop.approve_rush.action",
        "shop.RushRequest",
        "shop.RushRequest.entity",
        "1.0.0",
    );
    let mapping = toy_mapping(&json!([{
        "id": "rush", "source": { "dataset": "requests" },
        "target": { "entity": "shop.RushRequest.entity", "interface": "shop.RequestScope.interface" },
        "subject": "input.id", "sourceRecord": "input.id",
        "lifecycles": [{ "property": "status", "state": "\"open\"" }]
    }]));
    let mut source = read_json("ir/synthetic-contact.source_schema.json");
    source["artifactId"] = json!("shop.source");
    source["scope"] = json!({});
    source["payload"]["datasets"][0]["id"] = json!("requests");
    source["payload"]["datasets"][0]["nativeName"] = json!("requests");
    let field = source["payload"]["fields"][0].clone();
    source["payload"]["fields"] = json!([
        { "dataset": "requests", "name": "id", "nativeType": "text", "ordinal": 0, "required": true, "typeCandidate": field["typeCandidate"] },
        { "dataset": "requests", "name": "status", "nativeType": "text", "ordinal": 1, "required": true, "typeCandidate": field["typeCandidate"] }
    ]);
    let source = envelope(source);
    let mut mapping = serde_json::to_value(mapping).expect("mapping");
    mapping["payload"]["interfaces"] = json!(["shop.RequestScope.interface"]);
    mapping["dependencies"] = json!([
        ir::dependency("shop.source", "source_schema", "1.0.0"),
        ir::dependency("shop.RushRequest.entity", "entity", "1.0.0"),
        ir::dependency("shop.RequestScope.interface", "entity", "1.0.0")
    ]);
    mapping["payload"]["source"]["sha256"] = json!(
        norn_checker::receipt::ArtifactRef::of(&source)
            .expect("source hash")
            .sha256
    );
    let artifacts = [parent, child, action, envelope(mapping), source, contract];
    let catalog = admitted_catalog(&artifacts, &[]);
    assert_eq!(
        pin(&catalog.writes[0].target),
        "shop.Request.entity@1.0.0 transition:shop.Request#status/approve"
    );
    assert_eq!(catalog.mappings.len(), 2);
    assert!(catalog.mappings.iter().any(|row| pin(&row.target) == "shop.Request.entity@1.0.0 property:shop.Request#status"));
    assert!(
        catalog
            .mappings
            .iter()
            .all(|row| catalog.contains(&row.target))
    );
}

#[test]
fn a_law_on_an_action_binds_its_pinned_version() {
    let action = |version: &str| {
        let mut action = read_json(INVOICE);
        action["version"] = json!(version);
        envelope(action)
    };
    let mut law = law_fixtures("laws").remove(0);
    law["payload"]["subject"] = json!("commerce.SalesOrder");
    law["payload"]["response"] =
        json!({ "kind": "action", "artifactId": "commerce.sales_order.submit_invoice.action" });
    law["dependencies"] = json!([ir::dependency(
        "commerce.sales_order.submit_invoice.action",
        "action",
        "0.2.0"
    )]);
    let catalog = catalog(
        &[sales_order(), envelope(law)],
        &[action("0.1.0"), action("0.2.0")],
    );
    let Some(LawBinding::Action { target }) = &catalog.laws[0].binds else {
        panic!("the law binds an action");
    };
    assert_eq!(target.version, "0.2.0");
}

fn approve_action(id: &str, object_kind: &str, entity: &str, version: &str) -> ArtifactEnvelope {
    envelope(ir::Envelope::draft(id, "action", "shop", "approve", "1.0.0").payload(json!({
            "actionId": id.strip_suffix(".action").expect("action id"), "scopeRequired": ["orgId"], "idempotent": false,
            "ledgered": false, "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" } }), &["id"]),
            "outputSchema": ir::empty_schema(),
            "writes": [{ "entityKind": object_kind, "change": "modified" }],
            "effectProgram": {
                "kind": "fire_transition", "objectIdField": "id",
                "objectKind": object_kind, "entityArtifactId": entity,
                "entityArtifactVersion": version, "lifecycle": "status", "transition": "approve"
            }
        })))
}

#[test]
fn installed_supertype_pins_follow_admission_with_ambiguous_versions() {
    let [parent, child] = request_types();
    let action = approve_action(
        "shop.approve.action",
        "shop.RushRequest",
        "shop.RushRequest.entity",
        "1.0.0",
    );
    let projected = admitted_catalog(
        &[child.clone(), action.clone()],
        std::slice::from_ref(&parent),
    );
    assert!(
        !projected
            .artifact("shop.Request.entity", "1.0.0")
            .expect("supertype pin")
            .candidate
    );
    expect!["shop.approve.action FireTransition shop.Request.entity@1.0.0 transition:shop.Request#status/approve"].assert_eq(&writes(&projected));
    let newer = ArtifactEnvelope {
        version: "2.0.0".into(),
        ..child.clone()
    };
    let base = [newer, child, parent];
    let effective = ScopedView::uniform(&base, &BTreeSet::new()).into_catalog();
    assert!(matches!(
        effective.object_type("shop.RushRequest.entity"),
        Some(Err(_))
    ));
    assert_eq!(catalog(&[action], &base).writes, []);
}

fn case_artifact(entry: &Value) -> ArtifactEnvelope {
    let mut value = read_json(
        entry
            .as_str()
            .or_else(|| entry["fixture"].as_str())
            .expect("fixture path"),
    );
    for (key, member) in entry
        .get("patch")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        value[key] = member.clone();
    }
    envelope(value)
}

fn admitted_write_types(writer: &ArtifactEnvelope) -> BTreeSet<String> {
    let payload = json!(writer.payload.to_json_value());
    if payload.get("effectProgram").is_some() {
        payload["writes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["entityKind"].as_str().map(str::to_owned))
            .collect()
    } else {
        payload
            .pointer("/outputSchema/properties/facts/items/properties/objectType/enum")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| row.as_str().map(str::to_owned))
            .collect()
    }
}

#[test]
fn over_every_admitted_fixture_set_the_catalog_writes_what_admission_admits() {
    let dir = crate::core_preservation_fixtures::repo_root().join("fixtures/ir/artifact-set");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .expect("cases")
        .map(|entry| entry.expect("case").path())
        .filter(|path| path.to_string_lossy().ends_with(".case.json"))
        .collect();
    paths.sort();
    let mut checked = 0usize;
    for path in paths {
        let case = crate::core_preservation_fixtures::read_json(&path);
        if case["expect"]
            .as_array()
            .is_none_or(|rows| !rows.is_empty())
            || case.get("tenant").is_some()
        {
            continue;
        }
        let load = |key| {
            case[key]
                .as_array()
                .into_iter()
                .flatten()
                .map(case_artifact)
                .collect::<Vec<_>>()
        };
        let (artifacts, base) = (load("artifacts"), load("base"));
        let registry = case["registry"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|name| PropertyTypeName(name.as_str().expect("registry name").into()))
            .collect();
        let context = EntityArtifactSetContext {
            base: &base,
            registry: &registry,
            tenant: None,
        };
        assert_eq!(check_artifact_set(&artifacts, &context), [], "{path:?}");
        let projected = project(&artifacts, &base, &registry).expect("catalog");
        for writer in artifacts.iter().chain(&base).filter(|writer| {
            matches!(
                writer.kind(),
                norn_ir::ArtifactKind::Action | norn_ir::ArtifactKind::Rule
            )
        }) {
            let written: BTreeSet<_> = projected
                .writes
                .iter()
                .filter(|row| row.writer.artifact_id == writer.artifact_id)
                .filter_map(|row| match &row.target.member {
                    Member::Type { type_name }
                    | Member::Property { type_name, .. }
                    | Member::Transition { type_name, .. } => Some(type_name.clone()),
                    _ => None,
                })
                .collect();
            let admitted = admitted_write_types(writer);
            assert_eq!(written, admitted, "{path:?}: {}", writer.artifact_id);
            checked = checked.saturating_add(usize::from(!admitted.is_empty()));
        }
        assert!(
            projected
                .writes
                .iter()
                .all(|row| projected.contains(&row.target)),
            "{path:?}"
        );
    }
    assert!(checked >= 3, "admitted writers: {checked}");
}

#[test]
fn entity_projection_preserves_identity_declarations_and_order() {
    let artifact = envelope(
        ir::Envelope::draft(ORDER_ID, "entity", "commerce", "SalesOrder", "0.1.0").payload(
            ir::entity(ir::object_type(
                "commerce.SalesOrder",
                json!([ir::primitive_property("order_number", "text")]),
            )),
        ),
    );
    let projected = admitted_catalog(std::slice::from_ref(&artifact), &[]);
    assert_eq!(
        pin(&projected.types[0].at),
        "commerce.SalesOrder.entity@0.1.0 type:commerce.SalesOrder"
    );
    assert!(projected.contains(&projected.types[0].at));
    assert_eq!(
        projected
            .properties
            .iter()
            .map(|row| pin(&row.at))
            .collect::<Vec<_>>(),
        ["commerce.SalesOrder.entity@0.1.0 property:commerce.SalesOrder#order_number"]
    );
    assert_eq!(projected, catalog(&[artifact], &[]));
}

#[test]
fn mapping_projection_uses_only_the_pinned_version_of_an_ambiguous_installed_type() {
    let old = sales_order();
    let new = ArtifactEnvelope {
        version: "2.0.0".into(),
        ..old.clone()
    };
    let mapping = example_mapping();
    for base in [[old.clone(), new.clone()], [new, old]] {
        for version in [None, Some("0.1.0"), Some("2.0.0")] {
            let mut candidate = mapping.clone();
            if let Some(version) = version {
                candidate.dependencies = vec![norn_ir::ArtifactDependency {
                    artifact_id: "commerce.SalesOrder.entity".into(),
                    kind: norn_ir::ArtifactKind::Entity,
                    version: Some(version.into()),
                    required: true,
                }];
            }
            let projected =
                project(&[candidate], &base, &BTreeSet::new()).expect("mapping projection");
            if let Some(version) = version {
                assert_ne!(projected.mappings, []);
                assert!(
                    projected
                        .mappings
                        .iter()
                        .all(|row| row.target.version == version)
                );
            } else {
                assert_eq!(projected.mappings, []);
            }
        }
    }
}

#[test]
fn local_lifecycle_states_keep_inherited_property_ownership() {
    let mut parent = read_json(ORDER);
    let object = &mut parent["payload"]["objectType"];
    for field in ["implements", "identity", "links"] {
        object[field] = json!([]);
    }
    object["properties"]
        .as_array_mut()
        .expect("properties")
        .retain(|p| p["id"] == "status");
    let mut child = parent.clone();
    child["artifactId"] = json!("commerce.Child.entity");
    let object = &mut child["payload"]["objectType"];
    object["name"] = json!("commerce.Child");
    object["extends"] = json!("commerce.SalesOrder");
    object["properties"] = json!([]);
    parent["payload"]["objectType"]["lifecycles"] = json!([]);
    let projected = admitted_catalog(&[parent, child].map(envelope), &[]);
    assert!(projected.contains(&MemberRef {
        artifact_id: "commerce.Child.entity".into(),
        version: "0.1.0".into(),
        member: Member::State {
            type_name: "commerce.Child".into(),
            lifecycle: "status".into(),
            state: "draft".into()
        }
    }));
    assert!(
        projected
            .properties
            .iter()
            .all(|row| row.at.artifact_id != "commerce.Child.entity")
    );
    assert!(
        projected
            .properties
            .iter()
            .any(|row| row.at.member.id() == "property:commerce.SalesOrder#status")
    );
}

fn assert_projection_write_refused(template: &Value, payload: Value) {
    let mut forged = template.clone();
    forged["payload"] = payload;
    assert_code(
        &norn_checker::check_artifact_json(&forged),
        "core.graph.catalog_write",
    );
}

#[test]
fn graph_catalog_retains_semantics_and_refuses_projection_writes() {
    let wire = law_fixtures("entities").remove(0);
    let law = law_fixtures("laws").remove(0);
    let artifacts = [envelope(wire.clone()), envelope(law)];
    assert_eq!(check_set(&artifacts, &[]), []);
    let retained = catalog(&[], &artifacts);
    for artifact in &artifacts {
        let row = retained
            .artifact(&artifact.artifact_id, &artifact.version)
            .expect("exact pin");
        assert!(!row.candidate);
        assert_eq!(
            row.sha256,
            norn_checker::receipt::ArtifactRef::of(artifact)
                .expect("hash")
                .sha256
        );
    }
    let law = &retained.laws[0];
    assert_eq!(
        law.at.member,
        Member::Law {
            law: "erpnext.no_unpaid_ship".into()
        }
    );
    let transition = &retained.transitions[0];
    let source = &wire["payload"]["objectType"]["lifecycles"][0]["transitions"][0];
    assert_eq!(json!(transition.from), source["from"]);
    assert_eq!(transition.to, source["to"].as_str().expect("state"));
    assert_eq!(transition.guards, []);
    assert_facets(&retained);
    for payload in [json!(law), json!(transition), json!(retained)] {
        assert_projection_write_refused(&wire, payload);
    }
    assert_eq!(catalog(&[], &artifacts), retained);
}

#[test]
fn graph_catalog_edits_never_become_transition_definitions() {
    let [parent, child] = request_types();
    let projected = catalog(&[parent.clone(), child], &[]);
    hegel::Hegel::new(|tc| {
        let mut row = projected.transitions[0].clone();
        row.to = tc.draw(
            hegel::generators::text()
                .alphabet("abcdefghijklmnopqrstuvwxyz")
                .min_size(1)
                .max_size(20),
        );
        assert_projection_write_refused(&json!(parent), json!(row));
    })
    .run();
}

#[test]
fn graph_catalog_roles_follow_declarations_not_lifecycle_shape() {
    let [parent, _] = request_types();
    assert_eq!(
        catalog(std::slice::from_ref(&parent), &[]).types[0].role,
        norn_ir::ConceptRole::Thing
    );
    let mut old = serde_json::to_value(&parent).expect("parent");
    old["payload"]["objectType"]["role"] = json!("happening");
    let mut new = serde_json::to_value(&parent).expect("parent");
    new["version"] = json!("2.0.0");
    let versions = catalog(&[], &[envelope(old), envelope(new)]);
    assert_eq!(
        versions
            .types
            .iter()
            .map(|row| row.role)
            .collect::<Vec<_>>(),
        [norn_ir::ConceptRole::Happening, norn_ir::ConceptRole::Thing]
    );
    let marker = entity(
        "shop.Marker.interface",
        &ir::interface(json!({ "name": "shop.Marker", "role": "happening" })),
    );
    let mut specialized = serde_json::to_value(parent).expect("envelope");
    specialized["payload"]["objectType"]["implements"] = json!(["shop.Marker"]);
    let artifacts = [envelope(specialized), marker];
    assert!(
        admitted_catalog(&artifacts, &[])
            .types
            .iter()
            .all(|row| row.role == norn_ir::ConceptRole::Happening)
    );
}

#[test]
fn defined_concept_wire_distinguishes_malformed_and_unsupported_semantics() {
    let declaration = envelope(ir::Envelope::draft("test.HighValue", "defined_concept", "test", "HighValue", "1.0.0").depending_on(json!([ir::dependency("test.Item.entity", "entity", "1.0.0")])).payload(json!({
            "id": "test.HighValue", "version": "1.0.0",
            "base": { "artifactId": "test.Item.entity", "version": "1.0.0", "member": { "kind": "type", "typeName": "test.Item" } },
            "predicate": "self.amount > 100", "dependencies": [],
            "bounds": norn_ir::ResourceLimitProfile::norn_limits_v1()
        })));
    assert_eq!(norn_checker::check_artifact(&declaration), []);
    let wire = serde_json::to_value(&declaration).expect("wire");
    let positional = json!(["test.Item.entity", "1.0.0", {"kind":"type", "typeName":"test.Item"}]);
    let mut budget = wire["payload"]["bounds"].clone();
    budget["decide"] = json!([1, 1, 1]);
    for (field, value) in [
        ("base", positional.clone()),
        ("dependencies", json!([positional])),
        ("bounds", budget),
        ("base", json!(false)),
        ("bounds", json!({})),
        ("predicate", json!(1)),
        ("dependencies", json!([false])),
        ("members", json!([])),
    ] {
        let mut malformed = wire.clone();
        malformed["payload"][field] = value;
        let findings = norn_checker::check_artifact(&envelope(malformed));
        let codes: Vec<_> = findings.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(
            codes,
            ["defined_concept.validation.invalid_payload"],
            "{field}"
        );
    }
}

fn check_ref_lifecycle(hops: usize) {
    let values = ir::enum_type(&["open", "closed"]);
    let types: Vec<_> = (0..hops).map(|i| json!({ "name": format!("test.state{i}"),
        "type": if i == 0 { values.clone() } else { json!({ "kind": "ref", "name": format!("test.state{}", i.saturating_sub(1)) }) } })).collect();
    let artifacts = [
        entity(
            "test.types.entity",
            &json!({ "entityVersion": "2.0", "propertyTypes": types }),
        ),
        entity(
            "test.Order.entity",
            &ir::entity(json!({ "name": "test.Order",
            "properties": [{ "id": "status", "type": { "kind": "ref", "name": format!("test.state{}", hops.saturating_sub(1)) } }],
            "lifecycles": [ir::lifecycle("status", &["open"], &["closed"], json!([ir::transition("finish", &["open"], "closed")]))] })),
        ),
    ];
    let projected = admitted_catalog(&artifacts, &[]);
    assert_eq!(
        json!(projected.properties),
        json!([{
            "at": { "artifactId": "test.Order.entity", "version": "1.0.0",
                "member": { "kind": "property", "typeName": "test.Order", "property": "status" } },
            "computed": false,
            "lifecycle": { "states": ["open", "closed"], "initial": ["open"], "terminal": ["closed"] }
        }]),
        "hops {hops}"
    );
    assert_eq!(projected, catalog(&artifacts, &[]), "hops {hops}");
}

#[test]
fn enum_alias_chains_preserve_lifecycle_metadata() {
    for hops in 1usize..8 {
        check_ref_lifecycle(hops);
    }
}

fn interface_lifecycle_catalog_fixtures() -> Vec<ArtifactEnvelope> {
    let parent_iface = entity(
        "test.a.ParentContract.interface",
        &ir::interface(json!({
            "name": "test.a.ParentContract",
            "properties": [ir::property("status", ir::enum_type(&["open", "done"]))],
            "lifecycles": [ir::lifecycle("status", &["open"], &["done"], json!([ir::transition("finish", &["open"], "done")]))]
        })),
    );
    let child_iface = entity(
        "test.z.ChildContract.interface",
        &ir::interface(json!({
            "name": "test.z.ChildContract",
            "extends": ["test.a.ParentContract"],
            "lifecycles": [ir::lifecycle("status", &["open"], &["done"], json!([{
                    "id": "finish",
                    "from": ["open"],
                    "to": "done",
                    "guards": ["self.ready == true"]
                }]))]
        })),
    );
    let obj = entity(
        "test.Task.entity",
        &ir::entity(json!({
            "name": "test.Task",
            "implements": ["test.a.ParentContract", "test.z.ChildContract"],
            "properties": [
                ir::primitive_property("code", "text"),
                ir::primitive_property("ready", "boolean"),
                {
                    "id": "status",
                    "type": ir::enum_type(&["open", "done"]),
                    "default": "open"
                }
            ],
            "identity": [ir::object_type("primary", json!(["code"]))]
        })),
    );
    let mut action = json!(approve_action(
        "test.task.finish.action",
        "test.Task",
        "test.Task.entity",
        "1.0.0"
    ));
    action["namespace"] = json!("test");
    action["name"] = json!("finish");
    action["dependencies"] = json!([ir::dependency("test.Task.entity", "entity", "1.0.0")]);
    action["payload"]["inputSchema"] =
        ir::closed_schema(json!({"code":{"type":"string"}}), &["code"]);
    action["payload"]["effectProgram"]["objectIdField"] = json!("code");
    action["payload"]["effectProgram"]["transition"] = json!("finish");
    vec![parent_iface, child_iface, obj, envelope(action)]
}

#[test]
fn interface_lifecycles_project_and_pin_narrowing_child_transitions() {
    let projected = admitted_catalog(&interface_lifecycle_catalog_fixtures(), &[]);
    let parent = projected
        .properties
        .iter()
        .find(|row| row.at.member.id() == "property:test.a.ParentContract#status")
        .expect("parent status");
    assert_eq!(
        parent.lifecycle.as_ref().expect("lifecycle").states,
        ["open", "done"]
    );
    assert!(projected.contains(&MemberRef {
        artifact_id: "test.z.ChildContract.interface".into(),
        version: "1.0.0".into(),
        member: Member::State {
            type_name: "test.z.ChildContract".into(),
            lifecycle: "status".into(),
            state: "open".into()
        }
    }));
    assert!(projected.writes.iter().any(|row| row.writer.artifact_id == "test.task.finish.action"
        && pin(&row.target) == "test.z.ChildContract.interface@1.0.0 transition:test.z.ChildContract#status/finish"
        && row.via == WriteVia::FireTransition));
}
