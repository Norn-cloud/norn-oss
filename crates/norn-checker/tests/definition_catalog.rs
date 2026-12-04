#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! Correspondence to verification/definition-catalog-v1/SPEC.md.
use crate::ir_fixture as ir;
use norn_checker::definition_catalog::project;
use norn_checker::entity_scopes::ScopedView;
use norn_checker::{EntityArtifactSetContext, check_artifact_set, resolve_artifact_set};
use norn_ir::definition_catalog::{
    ArtifactKey, DefinitionCatalog, DependencyVia, DependsOnRow, LawBinding, MapRule, Member,
    MemberRef, TypeKind, WriteVia,
};
use norn_ir::mapping::GapReason;
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};
use std::collections::BTreeSet;
const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
fn read_json(path: &str) -> Value {
    crate::core_preservation_fixtures::read_json(&std::path::Path::new(ROOT).join(path))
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
    let findings = crate::checker_fixture::check_set(artifacts, base);
    assert_eq!(findings, [], "{findings:?}");
    catalog(artifacts, base)
}

fn sales_order() -> ArtifactEnvelope {
    envelope(read_json(
        "fixtures/ir/legacy-core/commerce.SalesOrder.entity.json",
    ))
}

fn submit_invoice() -> ArtifactEnvelope {
    envelope(read_json(
        "fixtures/ir/commerce-sales-order-submit-invoice.action.json",
    ))
}

fn order_member(member: Member) -> MemberRef {
    MemberRef {
        artifact_id: "commerce.SalesOrder.entity".to_owned(),
        version: "0.1.0".to_owned(),
        member,
    }
}

fn invoice_transition() -> MemberRef {
    order_member(Member::Transition {
        type_name: "commerce.SalesOrder".to_owned(),
        lifecycle: "status".to_owned(),
        transition: "invoice".to_owned(),
    })
}

#[test]
fn types_properties_links_and_transitions_bind_their_declaring_artifact() {
    let catalog = catalog(&[sales_order()], &[]);

    let artifact = catalog
        .artifact("commerce.SalesOrder.entity", "0.1.0")
        .expect("the artifact is pinned");
    assert!(artifact.candidate);
    assert_eq!(artifact.sha256.len(), 64);
    assert!(artifact.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()));

    let order_type = &catalog.types[0];
    assert_eq!(
        order_type.at,
        order_member(Member::Type {
            type_name: "commerce.SalesOrder".to_owned()
        })
    );
    assert_eq!(order_type.kind, TypeKind::ObjectType);
    assert_eq!(order_type.implements, ["core.Order"]);

    let status = catalog
        .properties
        .iter()
        .find(|row| row.at.member.id() == "property:commerce.SalesOrder#status")
        .expect("status is a property row");
    let machine = status.lifecycle.as_ref().expect("status owns a lifecycle");
    assert_eq!(
        machine.states,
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
    assert_eq!(machine.initial, ["draft"]);
    assert!(!status.computed);
    assert!(catalog.contains(&order_member(Member::State {
        type_name: "commerce.SalesOrder".to_owned(),
        lifecycle: "status".to_owned(),
        state: "invoiced".to_owned(),
    })));
    assert!(!catalog.contains(&order_member(Member::State {
        type_name: "commerce.SalesOrder".to_owned(),
        lifecycle: "status".to_owned(),
        state: "shipped".to_owned(),
    })));

    let invoice = catalog
        .transitions
        .iter()
        .find(|row| row.at == invoice_transition())
        .expect("invoice is a transition row");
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
fn an_action_effect_is_an_authored_write_of_the_pinned_transition() {
    let catalog = catalog(&[sales_order(), submit_invoice()], &[]);
    let writes: Vec<_> = catalog
        .writes
        .iter()
        .map(|row| (row.writer.artifact_id.as_str(), &row.target, row.via))
        .collect();
    assert_eq!(
        writes,
        [(
            "commerce.sales_order.submit_invoice.action",
            &invoice_transition(),
            WriteVia::FireTransition
        )]
    );
    assert!(catalog.contains(&catalog.writes[0].target));
}

#[test]
fn a_decide_graph_writes_only_the_declared_members_its_schema_admits() {
    let order = envelope(read_json(
        "fixtures/ir/entity-v2/artifact-set/commerce-purchase-order.entity.json",
    ));
    let rule = envelope(read_json(
        "fixtures/rule-ir-v2/valid/purchase-order-approval.rule.json",
    ));
    let catalog = catalog(&[order, rule], &[]);
    let mut writes: Vec<(String, WriteVia)> = catalog
        .writes
        .iter()
        .map(|row| (row.target.member.id(), row.via))
        .collect();
    writes.sort();
    // `create` writes the object; `transition` writes `submit` and `approve`
    // of `status`, the only lifecycle the schema names.
    assert_eq!(
        writes,
        [
            (
                "transition:commerce.PurchaseOrder#status/approve".to_owned(),
                WriteVia::FactTransition
            ),
            (
                "transition:commerce.PurchaseOrder#status/submit".to_owned(),
                WriteVia::FactTransition
            ),
            (
                "type:commerce.PurchaseOrder".to_owned(),
                WriteVia::FactObject
            ),
        ]
    );
}

#[test]
fn dependencies_resolve_to_exact_versions_including_the_base() {
    let mut action = read_json("fixtures/ir/commerce-sales-order-submit-invoice.action.json");
    action["dependencies"] = json!([ir::dependency(
        "commerce.SalesOrder.entity",
        "entity",
        "0.1.0"
    )]);
    let catalog = catalog(&[envelope(action)], &[sales_order()]);

    assert_eq!(
        catalog.depends_on,
        [DependsOnRow {
            from: ArtifactKey {
                artifact_id: "commerce.sales_order.submit_invoice.action".to_owned(),
                version: "0.1.0".to_owned(),
            },
            to: ArtifactKey {
                artifact_id: "commerce.SalesOrder.entity".to_owned(),
                version: "0.1.0".to_owned(),
            },
            via: DependencyVia::Dependency,
        }]
    );
    let base = catalog
        .artifact("commerce.SalesOrder.entity", "0.1.0")
        .expect("the referenced base artifact is pinned");
    assert!(!base.candidate);
    // Base definitions are projected too, so rules can reach them.
    assert!(catalog.contains(&invoice_transition()));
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
    let mapping = example_mapping();
    let catalog = catalog(&[sales_order(), mapping], &[]);
    let mut rows: Vec<(String, MapRule)> = catalog
        .mappings
        .iter()
        .map(|row| {
            assert_eq!(row.map.member.id(), "map:sales_order");
            assert_eq!(row.dataset, "Sales Order");
            assert_eq!(row.target.artifact_id, "commerce.SalesOrder.entity");
            (row.target.member.id(), row.rule.clone())
        })
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [
            (
                "link:commerce.SalesOrder#amended_from".to_owned(),
                MapRule::Gap {
                    reason: GapReason::Deferred
                }
            ),
            (
                "link:commerce.SalesOrder#counterparty".to_owned(),
                MapRule::Link {}
            ),
            (
                "property:commerce.SalesOrder#status".to_owned(),
                MapRule::Lifecycle {}
            ),
            (
                "property:commerce.SalesOrder#total_amount".to_owned(),
                MapRule::Property {}
            ),
            ("type:commerce.SalesOrder".to_owned(), MapRule::Object {}),
        ]
    );
    // Observation is not authorship: a mapping adds no write.
    assert_eq!(catalog.writes, []);
}

#[test]
fn laws_bind_their_subject_and_response() {
    let mut artifacts: Vec<ArtifactEnvelope> = Vec::new();
    for path in ["fixtures/law-ir/entities.json", "fixtures/law-ir/laws.json"] {
        let Value::Array(values) = read_json(path) else {
            panic!("{path} is a list of artifacts");
        };
        artifacts.extend(values.into_iter().map(envelope));
    }
    let catalog = catalog(&artifacts, &[]);
    assert_eq!(catalog.laws.len(), 5);
    let identity = catalog
        .laws
        .iter()
        .find(|row| row.at.artifact_id == "erpnext.invariant_identity.law")
        .expect("the invariant law is a row");
    let purchase_order = MemberRef {
        artifact_id: "erpnext.PurchaseOrder.entity".to_owned(),
        version: "0.1.0".to_owned(),
        member: Member::Type {
            type_name: "erpnext.PurchaseOrder".to_owned(),
        },
    };
    assert_eq!(identity.subject, purchase_order);
    assert!(catalog.contains(&identity.subject));
    assert_eq!(
        identity.binds,
        Some(LawBinding::Invariant {
            owner: purchase_order,
            invariant: "amount_frozen".to_owned(),
        })
    );
    assert!(
        catalog
            .laws
            .iter()
            .filter(|row| row.at.artifact_id != "erpnext.invariant_identity.law")
            .all(|row| row.binds.is_none())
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
    envelope(ir::Envelope::draft(id, "entity", "shop", id, "1.0.0").payload(payload.clone()))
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
fn extension_members_bind_to_the_extension_that_declares_them() {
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
            "namespace": "acme", "target": "shop.Order",
            "properties": [ir::primitive_property("acme_tier", "text")]
        })),
    );
    let mapping = toy_mapping(&json!([{
        "id": "order", "source": { "dataset": "orders" },
        "target": { "entity": "shop.Order.entity", "interface": "shop.Order.entity" },
        "subject": "input.id", "sourceRecord": "input.id",
        "properties": [{ "property": "acme_tier", "value": "input.tier" }]
    }]));
    let catalog = catalog(&[order, extension, mapping], &[]);
    let tier = catalog
        .mappings
        .iter()
        .find(|row| row.rule == MapRule::Property {})
        .expect("the extension property is mapped");
    assert_eq!(tier.target.artifact_id, "acme.Order.extension");
    assert!(catalog.contains(&tier.target));
    assert!(
        catalog
            .facets
            .iter()
            .all(|row| catalog.contains(&row.concept) && catalog.contains(&row.member))
    );
}

#[test]
fn a_map_with_no_member_rules_is_still_a_member() {
    let order = entity(
        "shop.Order.entity",
        &ir::entity(ir::object_type(
            "shop.Order",
            json!([ir::primitive_property("id", "text")]),
        )),
    );
    let mapping = toy_mapping(&json!([{
        "id": "order", "source": { "dataset": "orders" },
        "target": { "entity": "shop.Order.entity", "interface": "shop.Order.entity" },
        "subject": "input.id", "sourceRecord": "input.id"
    }]));
    let catalog = catalog(&[order, mapping], &[]);
    assert!(catalog.contains(&MemberRef {
        artifact_id: "shop.orders.mapping".to_owned(),
        version: "1.0.0".to_owned(),
        member: Member::ObjectMap {
            map: "order".to_owned()
        },
    }));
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
    for inherited in [false, true] {
        for installed_child in [false, true] {
            let [parent, child] = order_row_fixture();
            let mut candidates = vec![parent];
            let mut base = Vec::new();
            if installed_child {
                base.push(child);
            } else {
                candidates.push(child);
            }
            let (action, subject, expected) = if inherited {
                candidates.push(entity(
                    "shop.RushOrder.entity",
                    &ir::entity(json!({
                        "name": "shop.RushOrder", "extends": "shop.Order", "properties": []
                    })),
                ));
                (
                    "shop.edit_rush",
                    "shop.RushOrder",
                    [
                        "shop.OrderLine.entity type:shop.OrderLine",
                        "shop.RushOrder.entity type:shop.RushOrder",
                    ],
                )
            } else {
                (
                    "shop.edit_order",
                    "shop.Order",
                    [
                        "shop.Order.entity type:shop.Order",
                        "shop.OrderLine.entity type:shop.OrderLine",
                    ],
                )
            };
            candidates.push(edit_order_rows(action, subject));
            let catalog = admitted_catalog(&candidates, &base);
            let line = catalog
                .artifact("shop.OrderLine.entity", "1.0.0")
                .expect("child type is projected");
            assert_eq!(line.candidate, !installed_child);
            let targets: Vec<_> = catalog
                .writes
                .iter()
                .map(|row| {
                    assert_eq!(row.via, WriteVia::MutateRows);
                    format!("{} {}", row.target.artifact_id, row.target.member.id())
                })
                .collect();
            assert_eq!(targets, expected);
        }
    }
}

#[test]
fn installed_dependencies_of_installed_artifacts_are_projected() {
    // A candidate pack ships an installed action; the action's entity is
    // installed too and only the action references it.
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
            "packId": "commerce.invoicing", "packVersion": "0.1.0", "packKind": "composition",
            "artifacts": [{
                "artifactId": "commerce.sales_order.submit_invoice.action",
                "kind": "action", "version": "0.1.0"
            }]
        })),
    );
    let catalog = catalog(&[pack], &[submit_invoice(), sales_order()]);
    let order = catalog
        .artifact("commerce.SalesOrder.entity", "0.1.0")
        .expect("the action's installed entity is pinned");
    assert!(!order.candidate);
    assert!(catalog.contains(&catalog.writes[0].target));
    assert_eq!(catalog.writes[0].target, invoice_transition());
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
    let Value::Array(laws) = read_json("fixtures/law-ir/laws.json") else {
        panic!("laws.json is a list");
    };
    let mut law = laws[0].clone();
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

fn request_member(member: Member) -> MemberRef {
    MemberRef {
        artifact_id: "shop.Request.entity".to_owned(),
        version: "1.0.0".to_owned(),
        member,
    }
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
    let action = envelope(ir::Envelope::draft("shop.approve_rush.action", "action", "shop", "approve", "1.0.0").payload(json!({
            "actionId": "shop.approve_rush", "scopeRequired": ["orgId"], "idempotent": false,
            "ledgered": false, "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" } }), &["id"]),
            "outputSchema": ir::empty_schema(),
            "writes": [{ "entityKind": "shop.RushRequest", "change": "modified" }],
            "effectProgram": {
                "kind": "fire_transition", "objectIdField": "id",
                "objectKind": "shop.RushRequest", "entityArtifactId": "shop.RushRequest.entity",
                "entityArtifactVersion": "1.0.0", "lifecycle": "status", "transition": "approve"
            }
        })));
    let mapping = toy_mapping(&json!([{
        "id": "rush", "source": { "dataset": "requests" },
        "target": { "entity": "shop.RushRequest.entity", "interface": "shop.RequestScope.interface" },
        "subject": "input.id", "sourceRecord": "input.id",
        "lifecycles": [{ "property": "status", "state": "\"open\"" }]
    }]));
    let mut source = read_json("fixtures/ir/synthetic-contact.source_schema.json");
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
        catalog.writes[0].target,
        request_member(Member::Transition {
            type_name: "shop.Request".to_owned(),
            lifecycle: "status".to_owned(),
            transition: "approve".to_owned(),
        })
    );
    let targets: Vec<&MemberRef> = catalog.mappings.iter().map(|row| &row.target).collect();
    // The inherited lifecycle property binds the parent's row; the object
    // row is the map's own type.
    assert_eq!(targets.len(), 2);
    assert!(targets.contains(&&request_member(Member::Property {
        type_name: "shop.Request".to_owned(),
        property: "status".to_owned(),
    })));
    assert!(targets.iter().all(|target| catalog.contains(target)));
}

#[test]
fn a_law_on_an_action_binds_its_pinned_version() {
    let action = |version: &str| {
        let mut action = read_json("fixtures/ir/commerce-sales-order-submit-invoice.action.json");
        action["version"] = json!(version);
        envelope(action)
    };
    let Value::Array(laws) = read_json("fixtures/law-ir/laws.json") else {
        panic!("laws.json is a list");
    };
    let mut law = laws[0].clone();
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
            "actionId": "shop.approve", "scopeRequired": ["orgId"], "idempotent": false,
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
fn an_installed_supertype_reached_only_by_name_is_projected() {
    // The candidate subtype names its installed supertype through `extends`
    // and declares no envelope dependency on it.
    let [parent, child] = request_types();
    let action = approve_action(
        "shop.approve.action",
        "shop.RushRequest",
        "shop.RushRequest.entity",
        "1.0.0",
    );
    let catalog = admitted_catalog(&[child, action], &[parent]);
    let parent = catalog
        .artifact("shop.Request.entity", "1.0.0")
        .expect("the installed supertype is pinned");
    assert!(!parent.candidate);
    assert_eq!(catalog.writes.len(), 1);
    assert_eq!(catalog.writes[0].target.artifact_id, "shop.Request.entity");
    assert!(catalog.contains(&catalog.writes[0].target));
}

#[test]
fn two_installed_versions_of_one_type_bind_only_what_admission_binds() {
    // The checker does not admit two definitions of one type name: the
    // entity model reports a duplicate and neither version has an effective
    // view, so inherited members and owned collections fail closed. The
    // catalog binds exactly what admission binds: the pinned type's own
    // row, and nothing it would have to derive.
    let [parent, child] = request_types();
    let mut newer_child = serde_json::to_value(&child).expect("envelope encodes");
    newer_child["version"] = json!("2.0.0");
    let base = [envelope(newer_child), child, parent];
    let effective = ScopedView::uniform(&base, &BTreeSet::new()).into_catalog();
    assert!(matches!(
        effective.object_type("shop.RushRequest.entity"),
        Some(Err(_))
    ));
    let action = approve_action(
        "shop.approve.action",
        "shop.RushRequest",
        "shop.RushRequest.entity",
        "1.0.0",
    );
    let catalog = catalog(&[action], &base);
    // `approve` is inherited from `shop.Request`; with no admitted lineage
    // it binds nothing.
    assert_eq!(catalog.writes, []);
}

#[test]
fn a_decide_graph_writes_an_installed_type_it_names() {
    // The decision names `commerce.PurchaseOrder`, which only the installed
    // base defines, and declares no envelope dependency on it.
    let order = envelope(read_json(
        "fixtures/ir/entity-v2/artifact-set/commerce-purchase-order.entity.json",
    ));
    let rule = envelope(read_json(
        "fixtures/rule-ir-v2/valid/purchase-order-approval.rule.json",
    ));
    let catalog = catalog(&[rule], &[order]);
    let mut writes: Vec<(String, String, WriteVia)> = catalog
        .writes
        .iter()
        .map(|row| {
            (
                row.target.artifact_id.clone(),
                row.target.member.id(),
                row.via,
            )
        })
        .collect();
    writes.sort();
    assert_eq!(
        writes,
        [
            (
                "commerce.PurchaseOrder.entity".to_owned(),
                "transition:commerce.PurchaseOrder#status/approve".to_owned(),
                WriteVia::FactTransition
            ),
            (
                "commerce.PurchaseOrder.entity".to_owned(),
                "transition:commerce.PurchaseOrder#status/submit".to_owned(),
                WriteVia::FactTransition
            ),
            (
                "commerce.PurchaseOrder.entity".to_owned(),
                "type:commerce.PurchaseOrder".to_owned(),
                WriteVia::FactObject
            ),
        ]
    );
    assert!(
        catalog
            .writes
            .iter()
            .all(|row| catalog.contains(&row.target))
    );
}

fn case_artifact(entry: &Value) -> ArtifactEnvelope {
    let (fixture, overrides) = match entry {
        Value::String(path) => (path.as_str(), None),
        Value::Object(object) => (
            object["fixture"].as_str().expect("fixture path"),
            object.get("patch").and_then(Value::as_object),
        ),
        other @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_)) => {
            panic!("unexpected case artifact {other}")
        }
    };
    let mut value = read_json(&format!("fixtures/{fixture}"));
    for (key, member) in overrides.into_iter().flatten() {
        value[key] = member.clone();
    }
    envelope(value)
}

fn admitted_write_types(writer: &ArtifactEnvelope) -> BTreeSet<String> {
    let payload = serde_json::to_value(writer.payload.to_json_value()).expect("payload encodes");
    let strings = |value: &Value| -> Vec<String> {
        value.as_array().map_or_default(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
    };
    if payload.get("effectProgram").is_some() {
        payload["writes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|write| write["entityKind"].as_str().map(str::to_owned))
            .collect()
    } else {
        strings(&payload["outputSchema"]["properties"]["facts"]["items"]["properties"]["objectType"]["enum"])
            .into_iter()
            .collect()
    }
}

#[test]
fn over_every_admitted_fixture_set_the_catalog_writes_what_admission_admits() {
    let dir = format!("{ROOT}/fixtures/ir/artifact-set");
    let mut checked = 0;
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .expect("case directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.to_string_lossy().ends_with(".case.json"))
        .collect();
    paths.sort();
    for path in paths {
        let case: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("case reads"))
                .expect("case parses");
        // Admitted registry-layer sets (a tenant layer needs its own context).
        if case["expect"]
            .as_array()
            .is_none_or(|expect| !expect.is_empty())
            || case.get("tenant").is_some()
        {
            continue;
        }
        let load = |key: &str| -> Vec<ArtifactEnvelope> {
            case[key]
                .as_array()
                .into_iter()
                .flatten()
                .map(case_artifact)
                .collect()
        };
        let (artifacts, base) = (load("artifacts"), load("base"));
        let registry: BTreeSet<PropertyTypeName> = case["registry"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|name| PropertyTypeName(name.as_str().expect("registry name").to_owned()))
            .collect();
        let findings = check_artifact_set(
            &artifacts,
            &EntityArtifactSetContext {
                registry: &registry,
                base: &base,
                tenant: None,
            },
        );
        assert_eq!(
            findings,
            [],
            "{} is admitted: {:?}",
            path.display(),
            findings
                .iter()
                .map(|finding| finding.code.as_str())
                .collect::<Vec<_>>()
        );
        let catalog = project(&artifacts, &base, &registry).expect("catalog projects");
        for writer in artifacts.iter().chain(&base) {
            let written: BTreeSet<String> = catalog
                .writes
                .iter()
                .filter(|row| row.writer.artifact_id == writer.artifact_id)
                .filter_map(|row| match &row.target.member {
                    Member::Type { type_name }
                    | Member::Property { type_name, .. }
                    | Member::Transition { type_name, .. } => Some(type_name.clone()),
                    Member::Artifact {}
                    | Member::Link { .. }
                    | Member::State { .. }
                    | Member::ObjectMap { .. }
                    | Member::Law { .. } => None,
                })
                .collect();
            let is_writer = matches!(
                writer.kind(),
                norn_ir::ArtifactKind::Action | norn_ir::ArtifactKind::Rule
            );
            if !is_writer || (written.is_empty() && admitted_write_types(writer).is_empty()) {
                continue;
            }
            assert_eq!(
                written,
                admitted_write_types(writer),
                "{}: {}",
                path.display(),
                writer.artifact_id
            );
            assert!(
                catalog
                    .writes
                    .iter()
                    .all(|row| catalog.contains(&row.target))
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 3,
        "the admitted fixture sets exercise writers ({checked})"
    );
}
#[test]
fn entity_projection_preserves_identity_declarations_and_order() {
    let artifact: ArtifactEnvelope = serde_json::from_value(
        ir::Envelope::draft(
            "commerce.SalesOrder.entity",
            "entity",
            "commerce",
            "SalesOrder",
            "0.1.0",
        )
        .payload(ir::entity(ir::object_type(
            "commerce.SalesOrder",
            json!([ir::primitive_property("order_number", "text")]),
        ))),
    )
    .expect("fixture");
    let context = norn_checker::EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: &[],
        tenant: None,
    };
    assert_eq!(
        norn_checker::check_artifact_set(std::slice::from_ref(&artifact), &context),
        []
    );
    let catalog =
        project(std::slice::from_ref(&artifact), &[], &BTreeSet::new()).expect("projection");
    let at = |member| MemberRef {
        artifact_id: artifact.artifact_id.clone(),
        version: artifact.version.clone(),
        member,
    };
    assert!(catalog.contains(&at(Member::Type {
        type_name: "commerce.SalesOrder".into()
    })));
    assert_eq!(
        catalog
            .properties
            .iter()
            .map(|row| row.at.clone())
            .collect::<Vec<_>>(),
        [at(Member::Property {
            type_name: "commerce.SalesOrder".into(),
            property: "order_number".into()
        })]
    );
    assert_eq!(
        catalog,
        project(&[artifact], &[], &BTreeSet::new()).expect("repeat")
    );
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
    let mut parent: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/ir/legacy-core/commerce.SalesOrder.entity.json"
    ))
    .expect("fixture");
    parent["payload"]["objectType"]["implements"] = serde_json::json!([]);
    parent["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
        .retain(|p| p["id"] == "status");
    parent["payload"]["objectType"]["identity"] = serde_json::json!([]);
    parent["payload"]["objectType"]["links"] = serde_json::json!([]);
    let mut child = parent.clone();
    child["artifactId"] = "commerce.Child.entity".into();
    child["payload"]["objectType"]["name"] = "commerce.Child".into();
    child["payload"]["objectType"]["extends"] = serde_json::json!("commerce.SalesOrder");
    child["payload"]["objectType"]["properties"] = serde_json::json!([]);
    parent["payload"]["objectType"]["lifecycles"] = serde_json::json!([]);
    let artifacts = [parent, child].map(|value| serde_json::from_value(value).expect("envelope"));
    let registry = BTreeSet::new();
    let context = norn_checker::EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let findings = norn_checker::check_artifact_set(&artifacts, &context);
    assert_eq!(findings, [], "{findings:?}");
    let catalog = project(&artifacts, &[], &BTreeSet::new()).expect("projection");
    let state = MemberRef {
        artifact_id: "commerce.Child.entity".into(),
        version: "0.1.0".into(),
        member: Member::State {
            type_name: "commerce.Child".into(),
            lifecycle: "status".into(),
            state: "draft".into(),
        },
    };
    assert!(catalog.contains(&state));
    assert!(
        !catalog
            .properties
            .iter()
            .any(|row| row.at.artifact_id == state.artifact_id)
    );
    assert!(
        catalog
            .properties
            .iter()
            .any(|row| row.at.member.id() == "property:commerce.SalesOrder#status")
    );
}

#[test]
fn graph_catalog_retains_semantics_and_refuses_projection_writes() {
    let Value::Array(entities) = read_json("fixtures/law-ir/entities.json") else {
        panic!("entities")
    };
    let Value::Array(laws) = read_json("fixtures/law-ir/laws.json") else {
        panic!("laws")
    };
    let artifacts = [envelope(entities[0].clone()), envelope(laws[0].clone())];
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let findings = check_artifact_set(&artifacts, &context);
    assert_eq!(findings, [], "{findings:?}");
    let retained = project(&[], &artifacts, &registry).expect("retained catalog");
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
            law: laws[0]["payload"]["id"].as_str().expect("law id").into()
        }
    );
    let transition = &retained.transitions[0];
    let source = &entities[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][0];
    assert_eq!(
        serde_json::to_value(&transition.from).expect("states"),
        source["from"]
    );
    assert_eq!(transition.to, source["to"].as_str().expect("state"));
    assert_eq!(transition.guards, []);
    assert!(
        retained
            .facets
            .iter()
            .all(|row| retained.contains(&row.concept) && retained.contains(&row.member))
    );
    for payload in [
        serde_json::to_value(law).expect("law row"),
        serde_json::to_value(transition).expect("transition row"),
        serde_json::to_value(&retained).expect("catalog"),
    ] {
        let mut forged = entities[0].clone();
        forged["payload"] = payload;
        assert!(
            norn_checker::check_artifact_json(&forged)
                .iter()
                .any(|d| d.code.as_str() == "core.graph.catalog_write")
        );
    }
    assert_eq!(
        project(&[], &artifacts, &registry).expect("unchanged definitions"),
        retained
    );
}

proptest::proptest! {
    #[test]
    fn graph_catalog_edits_never_become_transition_definitions(target in "[a-z]{1,20}") {
        let [parent, child] = request_types();
        let retained = catalog(&[parent.clone(), child], &[]);
        let mut row = retained.transitions[0].clone();
        row.to = target;
        let mut forged = serde_json::to_value(&parent).expect("envelope");
        forged["payload"] = serde_json::to_value(row).expect("edited projection");
        proptest::prop_assert!(norn_checker::check_artifact_json(&forged).iter().any(|d| d.code.as_str() == "core.graph.catalog_write"));
    }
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
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    assert_eq!(check_artifact_set(&artifacts, &context), []);
    assert!(
        catalog(&artifacts, &[])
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

fn artifact(id: &str, payload: &Value) -> ArtifactEnvelope {
    serde_json::from_value(
        ir::Envelope::draft(id, "entity", "test", id, "1.0.0").payload(payload.clone()),
    )
    .expect("fixture")
}

fn check_ref_lifecycle(hops: usize) {
    let values = ir::enum_type(&["open", "closed"]);
    let types: Vec<_> = (0..hops).map(|i| json!({ "name": format!("test.state{i}"),
        "type": if i == 0 { values.clone() } else { json!({ "kind": "ref", "name": format!("test.state{}", i.saturating_sub(1)) }) } })).collect();
    let artifacts = [
        artifact(
            "test.types.entity",
            &json!({ "entityVersion": "2.0", "propertyTypes": types }),
        ),
        artifact(
            "test.Order.entity",
            &ir::entity(json!({ "name": "test.Order",
            "properties": [{ "id": "status", "type": { "kind": "ref", "name": format!("test.state{}", hops.saturating_sub(1)) } }],
            "lifecycles": [ir::lifecycle("status", &["open"], &["closed"], json!([ir::transition("finish", &["open"], "closed")]))] })),
        ),
    ];
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let findings = check_artifact_set(&artifacts, &context);
    assert_eq!(findings, [], "hops {hops}: {findings:?}");
    let catalog = project(&artifacts, &[], &registry).expect("projection");
    assert_eq!(
        json!(catalog.properties),
        json!([{
            "at": { "artifactId": "test.Order.entity", "version": "1.0.0",
                "member": { "kind": "property", "typeName": "test.Order", "property": "status" } },
            "computed": false,
            "lifecycle": { "states": ["open", "closed"], "initial": ["open"], "terminal": ["closed"] }
        }]),
        "hops {hops}"
    );
    assert_eq!(
        catalog,
        project(&artifacts, &[], &registry).expect("repeat"),
        "hops {hops}"
    );
}

#[test]
fn enum_alias_chains_preserve_lifecycle_metadata() {
    for hops in 1usize..8 {
        check_ref_lifecycle(hops);
    }
}

fn interface_lifecycle_finish_action() -> ArtifactEnvelope {
    envelope(
        ir::Envelope::draft(
            "test.task.finish.action",
            "action",
            "test",
            "finish",
            "1.0.0",
        )
        .depending_on(json!([ir::dependency(
            "test.Task.entity",
            "entity",
            "1.0.0"
        )]))
        .payload(json!({
            "actionId": "test.task.finish",
            "scopeRequired": ["orgId"],
            "idempotent": false,
            "ledgered": false,
            "inputSchema": ir::closed_schema(json!({ "code": { "type": "string" } }), &["code"]),
            "outputSchema": ir::empty_schema(),
            "writes": [{ "entityKind": "test.Task", "change": "modified" }],
            "effectProgram": {
                "kind": "fire_transition",
                "objectIdField": "code",
                "objectKind": "test.Task",
                "entityArtifactId": "test.Task.entity",
                "entityArtifactVersion": "1.0.0",
                "lifecycle": "status",
                "transition": "finish"
            }
        })),
    )
}

fn interface_lifecycle_catalog_fixtures() -> Vec<ArtifactEnvelope> {
    let parent_iface = artifact(
        "test.a.ParentContract.interface",
        &ir::interface(json!({
            "name": "test.a.ParentContract",
            "properties": [ir::property("status", ir::enum_type(&["open", "done"]))],
            "lifecycles": [ir::lifecycle("status", &["open"], &["done"], json!([ir::transition("finish", &["open"], "done")]))]
        })),
    );
    // Child interface sorts AFTER parent alphabetically and inherits `status`
    // without redeclaring it in `properties`, while narrowing `finish` with a guard.
    let child_iface = artifact(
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
    let obj = artifact(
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
    vec![
        parent_iface,
        child_iface,
        obj,
        interface_lifecycle_finish_action(),
    ]
}

#[test]
fn interface_lifecycles_project_and_pin_narrowing_child_transitions() {
    let fixtures = interface_lifecycle_catalog_fixtures();
    let catalog = admitted_catalog(&fixtures, &[]);

    // Parent interface projects PropertyRow.lifecycle, states, and transition.
    let parent_status = catalog
        .properties
        .iter()
        .find(|row| row.at.member.id() == "property:test.a.ParentContract#status")
        .expect("parent interface status property row");
    assert_eq!(
        parent_status
            .lifecycle
            .as_ref()
            .expect("parent status lifecycle")
            .states,
        ["open", "done"]
    );

    // Child interface projects Member::State rows even though `status` is inherited.
    let child_open_state = MemberRef {
        artifact_id: "test.z.ChildContract.interface".to_owned(),
        version: "1.0.0".to_owned(),
        member: Member::State {
            type_name: "test.z.ChildContract".to_owned(),
            lifecycle: "status".to_owned(),
            state: "open".to_owned(),
        },
    };
    assert!(
        catalog.contains(&child_open_state),
        "child interface emits state rows for inherited lifecycle property"
    );

    // FireTransition write pins the narrowing child interface (not parent `test.a.ParentContract`).
    let child_transition = MemberRef {
        artifact_id: "test.z.ChildContract.interface".to_owned(),
        version: "1.0.0".to_owned(),
        member: Member::Transition {
            type_name: "test.z.ChildContract".to_owned(),
            lifecycle: "status".to_owned(),
            transition: "finish".to_owned(),
        },
    };
    assert!(
        catalog.writes.iter().any(|row| {
            row.writer.artifact_id == "test.task.finish.action"
                && row.target == child_transition
                && row.via == WriteVia::FireTransition
        }),
        "action write pins narrowing child interface transition: {:?}",
        catalog.writes
    );
}
