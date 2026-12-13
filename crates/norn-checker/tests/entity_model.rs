#![allow(clippy::expect_used, missing_docs, reason = "integration-test crate")]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

use std::collections::BTreeSet;

use crate::checker_fixture::{code_pointers, diagnostic_cases};
use crate::ir_fixture as ir;
use norn_checker::{
    EntityContext, EntityModel, check_entity_model, effective_object_types,
    interfaces::codes as interface_codes, object_types::codes,
};
use norn_ir::{
    ExtensionNamespace, InterfaceDef, ObjectTypeDef, ObjectTypeExtension, PropertyTypeDef,
    PropertyTypeName,
};
use norn_testkit::{hegel, insta};
use serde::Deserialize;
use serde_json::{Value, json};

#[path = "support/model_codes.rs"]
mod model_codes;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Layer {
    interfaces: Vec<InterfaceDef>,
    object_types: Vec<ObjectTypeDef>,
    extensions: Vec<ObjectTypeExtension>,
}

impl Layer {
    fn model(&self) -> EntityModel<'_> {
        EntityModel {
            interfaces: &self.interfaces,
            object_types: &self.object_types,
            extensions: &self.extensions,
        }
    }
}

fn layer(json: Value) -> Layer {
    serde_json::from_value(json).expect("layer decodes")
}

macro_rules! fixtures {
    ($directory:literal; $($name:literal),+ $(,)?) => {
        vec![$(serde_json::from_str(include_str!(concat!(
            "../../../fixtures/ir/entity-v2/", $directory, "/", $name, ".json"
        ))).expect("fixture decodes")),+]
    };
}

fn base() -> Layer {
    Layer {
        interfaces: fixtures!("interfaces"; "party.interface", "order.interface"),
        object_types: fixtures!("object-types"; "customer.object-type", "employee.object-type",
            "key-account.object-type", "sales-order.object-type", "billing-profile.object-type",
            "project.object-type", "meta-table.object-type"),
        ..Layer::default()
    }
}

fn registry() -> BTreeSet<PropertyTypeName> {
    BTreeSet::from([PropertyTypeName("iso4217.currency_code".to_owned())])
}

fn catalog() -> Vec<PropertyTypeDef> {
    fixtures!("property-types"; "text.property-type", "boolean.property-type", "ref.property-type", "decimal.property-type")
}

fn run(candidate: &Layer, base: &Layer, tenant: Option<&str>) -> Vec<(String, String)> {
    let tenant = tenant.map(|name| ExtensionNamespace(name.to_owned()));
    code_pointers(check_entity_model(
        &candidate.model(),
        &EntityContext {
            base: base.model(),
            tenant: tenant.as_ref(),
            catalog: &catalog(),
            registry: &registry(),
        },
    ))
}

fn row(label: &str, findings: &[(String, String)]) -> String {
    if findings.is_empty() {
        return format!("{label}: clean\n");
    }
    let findings = findings
        .iter()
        .map(|(code, pointer)| format!("{code} {pointer}"))
        .collect::<Vec<_>>()
        .join(" | ");
    format!("{label}: {findings}\n")
}

#[test]
fn registered_model_diagnostics() {
    let one_object = |object| json!({"objectTypes":[object]});
    let one_interface = |interface| json!({"interfaces":[interface]});
    let one_extension = |extension| json!({"extensions":[extension]});
    let text = ir::primitive("text");
    let party_members = json!([
        ir::property("display_name", text.clone()),
        ir::property("email", text.clone())
    ]);
    let owner_with = |property| {
        let mut link = ir::link("owner", "crm.Customer", "one", "many");
        link["properties"] = json!([property]);
        one_object(json!({"name":"test.Thing", "links":[link]}))
    };
    let one_of_many = json!({"to":"one", "from":"many"});
    let required_one = json!({"to":"one", "from":"many", "required":true});
    let order_number = ir::primitive_property("order_number", "text");
    let registry_cases = diagnostic_cases! {
        interface_codes::INVALID_INHERITANCE, "/interfaces/0/extends" => one_interface(json!({"name":"test.Child","extends":["test.Absent"]}));
        interface_codes::DISJOINT_VIOLATION, "/interfaces/0/disjointWith/0" => one_interface(json!({"name":"test.Solo","disjointWith":["test.Solo"]}));
        codes::LINK_PROPERTY_MARKINGS_UNSUPPORTED, "/objectTypes/0/links/0/properties/0/markings" => owner_with(json!({ "id": "email", "type": text, "markings": ["pii.contact"] }));
        codes::LINK_PROPERTY_PROTECTION_UNSUPPORTED, "/objectTypes/0/links/0/properties/0/protected" => owner_with(json!({ "id": "marker", "type": text, "protected": true }));
        codes::SHADOWS_BASE, "/objectTypes/0/name" => one_object(json!({ "name": "crm.Customer" }));
        codes::INVALID_STATUS_DATE, "/objectTypes/0/status/since" => one_object(json!({ "name": "test.Thing", "status": { "state": "deprecated", "since": "2026-02-30" } }));
        codes::UNKNOWN_REPLACEMENT, "/objectTypes/0/status/replacedBy" => one_object(json!({ "name": "test.Thing", "status": { "state": "deprecated", "since": "2026-09-30", "replacedBy": "test.Missing" } }));
        codes::UNKNOWN_SUPERTYPE, "/objectTypes/0/extends" => one_object(json!({ "name": "test.Thing", "extends": "test.Missing" }));
        codes::INHERITANCE_CYCLE, "/objectTypes/0/extends" => one_object(json!({ "name": "test.Thing", "extends": "test.Thing" }));
        codes::OVERRIDE_TYPE_MISMATCH, "/objectTypes/0/properties/0/type" => one_object(json!({ "name": "test.Sub", "extends": "crm.Customer", "properties": [{ "id": "tier", "type": text }] }));
        codes::OVERRIDE_WIDENS_NULLABILITY, "/objectTypes/0/properties/0" => one_object(json!({ "name": "test.Sub", "extends": "crm.Customer", "properties": [{ "id": "display_name", "type": text, "constraints": { "nullable": true } }] }));
        codes::OVERRIDE_COMPUTED, "/objectTypes/0/properties/0" => one_object(json!({ "name": "test.Sub", "extends": "crm.Customer", "properties": [{ "id": "tier", "type": ir::enum_type(&["gold"]), "computed": ir::computed_program("enum-gold") }] }));
        codes::UNKNOWN_INTERFACE, "/objectTypes/0/implements/0" => one_object(json!({ "name": "test.Thing", "implements": ["test.Missing"] }));
        codes::INVALID_ACCOUNTING_LEG_DECLARATION, "/objectTypes/0/accountingLeg" => one_object(json!({ "name": "test.Thing", "accountingLeg": { "journalIdProperty": "leg", "legProperty": "leg" } }));
        codes::INVALID_OWNED_COLLECTION, "/objectTypes/0/ownedCollections/0/maxRows" => json!({ "objectTypes": [{ "name": "test.Parent", "links": [ir::link("lines", "test.Child", "many", "one")], "ownedCollections": [{ "id": "lines", "childType": "test.Child", "rowIdProperty": "row_id", "orderingKey": "idx", "cascadeOnParentDelete": true, "maxRows": 0 }] }, ir::object_type("test.Child", json!([{ "id": "row_id", "type": text }, ir::primitive_property("idx", "integer")]))] });
        codes::DUPLICATE_INTERFACE, "/objectTypes/0/implements/1" => one_object(json!({ "name": "test.Thing", "implements": ["party.Party", "party.Party"], "properties": party_members }));
        codes::MISSING_INTERFACE_PROPERTY, "/objectTypes/0/implements/0" => one_object(json!({ "name": "test.Thing", "implements": ["party.Party"], "properties": [{ "id": "display_name", "type": text }] }));
        codes::INTERFACE_PROPERTY_TYPE_MISMATCH, "/objectTypes/0/implements/0" => one_object(json!({ "name": "test.Thing", "implements": ["party.Party"], "properties": [ir::primitive_property("display_name", "integer"), { "id": "email", "type": text }] }));
        codes::ADDITIVITY_NOT_REFINED, "/objectTypes/0/implements/0" => json!({ "interfaces": [ir::object_type("test.Weighed", json!([ir::property("weight", json!({ "kind": "ref", "name": "inventory.net_weight", "additivity": { "kind": "additive" } }))]))], "objectTypes": [{ "name": "test.Thing", "implements": ["test.Weighed"], "properties": [ir::property("weight", json!({ "kind": "ref", "name": "inventory.net_weight", "additivity": { "kind": "semi_additive" } }))] }] });
        codes::INTERFACE_PROPERTY_WIDENS_NULLABILITY, "/objectTypes/0/implements/0" => one_object(json!({ "name": "test.Thing", "implements": ["party.Party"], "properties": [{ "id": "display_name", "type": text, "constraints": { "nullable": true } }, { "id": "email", "type": text }] }));
        codes::INTERFACE_REQUIREMENT_CONFLICT, "/objectTypes/0/implements/0" => json!({ "interfaces": [ir::object_type("test.Numbered", json!([ir::primitive_property("display_name", "integer")]))], "objectTypes": [{ "name": "test.Thing", "implements": ["party.Party", "test.Numbered"], "properties": party_members }] });
        codes::RESERVED_MEMBER_SEPARATOR, "/objectTypes/0/properties/0/id" => one_object(ir::object_type("test.Thing", json!([{ "id": "acme__tier", "type": text }])));
        codes::INVALID_EXTENSION_NAMESPACE, "/extensions/0/namespace" => one_extension(json!({ "namespace": "acme_co", "target": "crm.Customer" }));
        codes::UNKNOWN_EXTENSION_TARGET, "/extensions/0/target" => one_extension(json!({ "namespace": "acme", "target": "crm.Missing" }));
        codes::EXTENSION_SHADOWS_MEMBER, "/extensions/1/properties/0/id" => json!({ "extensions": [{ "namespace": "acme", "target": "crm.Customer", "properties": [{ "id": "acme__tier", "type": text }] }, { "namespace": "acme", "target": "crm.KeyAccount", "properties": [{ "id": "acme__tier", "type": text }] }] });
        codes::EXTENSION_OF_LOCAL_TYPE, "/extensions/0/target" => json!({ "objectTypes": [{ "name": "test.Thing" }], "extensions": [{ "namespace": "acme", "target": "test.Thing" }] });
        codes::UNSATISFIABLE_CONSTRAINTS, "/objectTypes/0/properties/0" => one_object(json!({ "name": "test.Sub", "extends": "crm.Customer", "properties": [{ "id": "display_name", "type": text, "constraints": { "minLength": 150 } }] }));
        interface_codes::INVALID_NAME, "/interfaces/0/name" => one_interface(json!({ "name": "party.party" }));
        interface_codes::DUPLICATE_NAME, "/interfaces/1/name" => json!({ "interfaces": [{ "name": "test.Named" }, { "name": "test.Named" }] });
        interface_codes::SHADOWS_BASE, "/interfaces/0/name" => one_interface(json!({ "name": "party.Party" }));
        interface_codes::INVALID_PROPERTY_ID, "/interfaces/0/properties/0/id" => one_interface(ir::object_type("test.Named", json!([{ "id": "legal__name", "type": text }])));
        interface_codes::DUPLICATE_PROPERTY_ID, "/interfaces/0/properties/1/id" => one_interface(ir::object_type("test.Named", json!([{ "id": "name", "type": text }, { "id": "name", "type": text }])));
        interface_codes::INVALID_STATUS_DATE, "/interfaces/0/status/since" => one_interface(json!({ "name": "test.Named", "status": { "state": "deprecated", "since": "2026-13-01" } }));
        interface_codes::UNKNOWN_REPLACEMENT, "/interfaces/0/status/replacedBy" => one_interface(json!({ "name": "test.Named", "status": { "state": "deprecated", "since": "2026-09-30", "replacedBy": "test.Named" } }));
        codes::INVALID_LINK_ID, "/objectTypes/0/links/0/id" => one_object(json!({ "name": "test.Thing", "links": [{ "id": "Owner", "target": "crm.Customer", "cardinality": one_of_many }] }));
        codes::DUPLICATE_LINK_ID, "/objectTypes/0/links/0/id" => one_object(json!({ "name": "test.Thing", "properties": [{ "id": "owner", "type": text }], "links": [{ "id": "owner", "target": "crm.Customer", "cardinality": one_of_many }] }));
        codes::UNKNOWN_LINK_TARGET, "/objectTypes/0/links/0/target" => one_object(json!({ "name": "test.Thing", "links": [{ "id": "owner", "target": "test.Missing", "cardinality": one_of_many }] }));
        codes::MEMBER_ID_CONFLICT, "/objectTypes/1/links/0/inverse" => json!({ "objectTypes": [ir::object_type("test.Thing", json!([{ "id": "owners", "type": text }])), { "name": "test.Owner", "links": [{ "id": "thing", "target": "test.Thing", "cardinality": one_of_many, "inverse": "owners" }] }] });
        codes::FOREIGN_INVERSE, "/objectTypes/0/links/0/inverse" => one_object(json!({ "name": "test.Thing", "links": [{ "id": "customer", "target": "crm.Customer", "cardinality": one_of_many, "inverse": "things" }] }));
        codes::LINK_OVERRIDE_TARGET_MISMATCH, "/objectTypes/0/links/0/target" => one_object(json!({ "name": "test.Sub", "extends": "commerce.SalesOrder", "links": [{ "id": "customer", "target": "hr.Employee", "cardinality": required_one }] }));
        codes::LINK_OVERRIDE_CHANGES_ACYCLIC, "/objectTypes/1/links/0/acyclic" => json!({ "objectTypes": [{"name":"test.Node", "links":[{"id":"parent", "target":"test.Node", "cardinality":{"to":"one","from":"many"}, "acyclic":true}]}, {"name":"test.SubNode", "extends":"test.Node", "links":[{"id":"parent", "target":"test.Node", "cardinality":{"to":"one","from":"many"}, "acyclic":false}]}] });
        codes::LINK_OVERRIDE_WIDENS_CARDINALITY, "/objectTypes/0/links/0/cardinality" => one_object(json!({ "name": "test.Sub", "extends": "commerce.SalesOrder", "links": [ir::link("customer", "crm.Customer", "one", "many")] }));
        codes::LINK_OVERRIDE_REDECLARES, "/objectTypes/0/links/0/inverse" => one_object(json!({ "name": "test.Sub", "extends": "commerce.SalesOrder", "links": [{ "id": "customer", "target": "crm.Customer", "cardinality": required_one, "inverse": "orders" }] }));
        codes::MISSING_INTERFACE_LINK, "/objectTypes/0/implements/0" => one_object(json!({ "name": "test.Order", "implements": ["commerce.Order"], "properties": [order_number] }));
        codes::INTERFACE_LINK_TARGET_MISMATCH, "/objectTypes/0/implements/0" => one_object(json!({ "name": "test.Order", "implements": ["commerce.Order"], "properties": [order_number], "links": [{ "id": "customer", "target": "meta.Table", "cardinality": required_one }] }));
        codes::INTERFACE_LINK_WIDENS_CARDINALITY, "/objectTypes/0/implements/0" => one_object(json!({ "name": "test.Order", "implements": ["commerce.Order"], "properties": [order_number], "links": [{ "id": "customer", "target": "crm.Customer", "cardinality": one_of_many }] }));
        codes::INVALID_INVARIANT_ID, "/objectTypes/0/invariants/0/id" => one_object(json!({ "name": "test.Thing", "invariants": [ir::invariant("Positive", true, "m")] }));
        codes::DUPLICATE_INVARIANT_ID, "/objectTypes/0/invariants/0/id" => one_object(json!({ "name": "test.Sub", "extends": "commerce.SalesOrder", "invariants": [ir::invariant("non_negative_total", true, "m")] }));
        codes::EMPTY_INVARIANT_EXPRESSION, "/objectTypes/0/invariants/0/rule/program/body/lets" => {
            let mut empty = ir::invariant("positive", true, "m");
            empty["rule"]["program"]["body"]["lets"] = json!([]);
            one_object(json!({ "name": "test.Thing", "invariants": [empty] }))
        };
        codes::INVALID_INVARIANT_EXPRESSION, "/objectTypes/0/invariants/0/rule/program" => {
            let mut invalid = ir::invariant("positive", true, "m");
            invalid["rule"]["program"]["body"]["result"] = json!(999);
            one_object(json!({ "name": "test.Thing", "invariants": [invalid] }))
        };
        codes::EMPTY_INVARIANT_MESSAGE, "/objectTypes/0/invariants/0/message" => one_object(json!({ "name": "test.Thing", "invariants": [ir::invariant("positive", true, "")] }));
        interface_codes::INVALID_LINK_ID, "/interfaces/0/links/0/id" => one_interface(json!({ "name": "test.Owned", "links": [{ "id": "acme__owner", "target": "party.Party", "cardinality": one_of_many }] }));
        interface_codes::DUPLICATE_LINK_ID, "/interfaces/0/links/0/id" => one_interface(json!({ "name": "test.Owned", "properties": [{ "id": "owner", "type": text }], "links": [{ "id": "owner", "target": "party.Party", "cardinality": one_of_many }] }));
        interface_codes::UNKNOWN_LINK_TARGET, "/interfaces/0/links/0/target" => one_interface(json!({ "name": "test.Owned", "links": [{ "id": "owner", "target": "test.Missing", "cardinality": one_of_many }] }));
    };
    let tenant_cases = diagnostic_cases! {
        codes::UNNAMESPACED_MEMBER, "/objectTypes/0/properties/0/id" => one_object(json!({ "name": "acme.Thing", "extends": "crm.Customer", "properties": [{ "id": "credit", "type": text }] }));
        codes::TENANT_TYPE_OUTSIDE_NAMESPACE, "/objectTypes/0/name" => one_object(json!({ "name": "crm.Special", "extends": "crm.Customer" }));
        codes::TENANT_TYPE_NOT_SUBTYPE, "/objectTypes/0/name" => one_object(json!({ "name": "acme.Thing" }));
        codes::EXTENSION_NAMESPACE_MISMATCH, "/extensions/0/namespace" => one_extension(json!({ "namespace": "globex", "target": "crm.Customer" }));
        interface_codes::TENANT_INTERFACE, "/interfaces/0/name" => one_interface(json!({ "name": "acme.Loyal" }));
    };

    assert_model_codes(&registry_cases, &tenant_cases);
}

fn assert_model_codes(
    registry_cases: &[(&str, &str, Value)],
    tenant_cases: &[(&str, &str, Value)],
) {
    let base = base();
    let mut covered = BTreeSet::new();
    for (tenant, cases) in [(None, registry_cases), (Some("acme"), tenant_cases)] {
        for (code, pointer, input) in cases {
            let findings = run(&layer(input.clone()), &base, tenant);
            assert_eq!(
                findings,
                [(code.to_string(), pointer.to_string())],
                "{input}"
            );
            covered.insert(*code);
        }
    }
    assert_eq!(
        covered,
        norn_checker::codes::REGISTRY
            .iter()
            .map(|entry| entry.code)
            .filter(|code| code.starts_with("interface."))
            .chain(model_codes::MODEL_CODES)
            .collect()
    );
}

#[test]
fn interface_graph_diagnostics() {
    let base = base();
    let check = |label, interfaces, objects| {
        let model = layer(json!({"interfaces":interfaces, "objectTypes":objects}));
        row(label, &run(&model, &base, None))
    };
    let mut rows = Vec::new();
    let parent = json!({"name":"test.A","properties":[{"id":"code","type":{"kind":"text"},"constraints":{"minLength":3}}],
        "invariants":[ir::nonempty_code("present")]});
    let child = json!({"name":"test.Child","extends":["test.A"],
        "invariants":[ir::nonempty_code("nonempty")]});
    let decoded: InterfaceDef = serde_json::from_value(child.clone()).expect("interface");
    assert_eq!(norn_checker::check_interface_local(&decoded), []);
    macro_rules! graph_cases {
        ($($label:literal: $interfaces:tt, $objects:tt;)*) => {
            $(rows.push(check($label, json!($interfaces), json!($objects)));)*
        };
    }
    graph_cases! {
        "parent member resolves": [parent, child], [];
        "unknown parent": [{"name":"test.Child","extends":["test.Absent"]}], [];
        "self parent": [{"name":"test.Child","extends":["test.Child"]}], [];
        "cyclic parents": [{"name":"test.A","extends":["test.B"]},{"name":"test.B","extends":["test.A"]}], [];
        "duplicate parent": [parent, {"name":"test.Child","extends":["test.A","test.A"]}], [];
        "incompatible property": [parent, {"name":"test.Child","extends":["test.A"],"properties":[ir::primitive_property("code","integer")]}], [];
        "impossible bounds": [parent, {"name":"test.B","properties":[{"id":"code","type":{"kind":"text"},"constraints":{"maxLength":2}}]}, {"name":"test.Child","extends":["test.A","test.B"]}], [];
    }
    let diamond = json!([parent, {"name":"test.Left","extends":["test.A"]}, {"name":"test.Right","extends":["test.A"]},
        {"name":"test.Child","extends":["test.Left","test.Right"],"links":[{"id":"parent","target":"test.A","cardinality":{"to":"one","from":"many","required":true}}]}]);
    for (label, properties) in [
        ("diamond", json!([ir::primitive_property("code", "text")])),
        (
            "diamond default",
            json!([{"id":"code","type":{"kind":"text"},"default":"x"}]),
        ),
        ("diamond missing property", json!([])),
    ] {
        rows.push(check(label, diamond.clone(), json!([{"name":"test.Thing","implements":["test.Child"],
            "properties":properties,"links":[{"id":"parent","target":"test.Child","cardinality":{"to":"one","from":"many","required":true}}]}])));
    }
    let effect = json!({"id":"subject","target":"test.Subject","inverse":"effects","cardinality":{"to":"one","from":"many"}});
    let effect_b = json!({"id":"alt","target":"test.Subject","inverse":"effects","cardinality":{"to":"one","from":"many"}});
    let needs_a = json!({"name":"test.NeedsA","links":[{"id":"effects","target":"test.A","cardinality":{"to":"many","from":"one"}}]});
    let needs_ev = json!({"name":"test.NeedsEv","links":[{"id":"effects","target":"test.Event","cardinality":{"to":"many","from":"one"}}]});
    graph_cases! {
        "compatible inverse sources": [{"name":"test.Event"}], [{"name":"test.Subject"},{"name":"test.A","implements":["test.Event"],"links":[effect]},{"name":"test.B","implements":["test.Event"],"links":[effect]}];
        "inherited shared inverse retains all": [{"name":"test.Event"}, needs_a], [{"name":"test.Subject"},{"name":"test.Sub","extends":"test.Subject","implements":["test.NeedsA"]},{"name":"test.A","implements":["test.Event"],"links":[effect]},{"name":"test.B","implements":["test.Event"],"links":[effect]}];
        "subtype shared inverse widens from": [{"name":"test.Event"}, needs_ev], [{"name":"test.Subject","implements":["test.NeedsEv"]},{"name":"test.A","implements":["test.Event"],"links":[effect]},{"name":"test.B","extends":"test.A","links":[effect_b]}];
    }
    let a = json!({"name":"test.A"});
    let b = json!({"name":"test.B","disjointWith":["test.A"]});
    graph_cases! {
        "separate implementors": [a,b], [{"name":"test.First","implements":["test.A"]},{"name":"test.Second","implements":["test.B"]}];
        "disjoint direct": [a,b], [{"name":"test.Both","implements":["test.A","test.B"]}];
        "disjoint symmetric": [a,b], [{"name":"test.Both","implements":["test.B","test.A"]}];
        "disjoint through interface": [a,b,{"name":"test.Child","extends":["test.A"]}], [{"name":"test.Both","implements":["test.Child","test.B"]}];
        "disjoint through supertype": [a,b], [{"name":"test.Parent","implements":["test.A"]},{"name":"test.Child","extends":"test.Parent","implements":["test.B"]}];
        "disjoint parents reported once": [a,b,{"name":"test.Child","extends":["test.A","test.B"]}], [{"name":"test.Both","implements":["test.Child"]}];
        "self disjoint reported once": [a,{"name":"test.Child","extends":["test.A"],"disjointWith":["test.Child"]}], [{"name":"test.Both","implements":["test.Child"]}];
        "invalid disjoint declarations": [a,{"name":"test.Child","extends":["test.A"],"disjointWith":["test.A","test.A","test.Missing"]}], [];
    }
    insta::assert_snapshot!(rows.concat(), @r"
        parent member resolves: clean
        unknown parent: interface.validation.invalid_inheritance /interfaces/0/extends
        self parent: interface.validation.invalid_inheritance /interfaces/0/extends
        cyclic parents: interface.validation.invalid_inheritance /interfaces/0/extends | interface.validation.invalid_inheritance /interfaces/1/extends
        duplicate parent: interface.validation.invalid_inheritance /interfaces/1/extends/1
        incompatible property: interface.validation.invalid_inheritance /interfaces/1/extends
        impossible bounds: interface.validation.invalid_inheritance /interfaces/2/extends
        diamond: clean
        diamond default: object_type.validation.default_violates_constraint /objectTypes/0/properties/0/default
        diamond missing property: object_type.validation.missing_interface_property /objectTypes/0/implements/0
        compatible inverse sources: clean
        inherited shared inverse retains all: object_type.validation.interface_link_target_mismatch /objectTypes/1/implements/0
        subtype shared inverse widens from: object_type.validation.member_id_conflict /objectTypes/2/links/0/inverse | object_type.validation.interface_link_widens_cardinality /objectTypes/0/implements/0
        separate implementors: clean
        disjoint direct: interface.validation.disjoint_violation /objectTypes/0/implements
        disjoint symmetric: interface.validation.disjoint_violation /objectTypes/0/implements
        disjoint through interface: interface.validation.disjoint_violation /objectTypes/0/implements
        disjoint through supertype: interface.validation.disjoint_violation /objectTypes/1/implements
        disjoint parents reported once: interface.validation.disjoint_violation /interfaces/2/extends
        self disjoint reported once: interface.validation.disjoint_violation /interfaces/1/disjointWith/0
        invalid disjoint declarations: interface.validation.disjoint_violation /interfaces/1/disjointWith/0 | interface.validation.disjoint_violation /interfaces/1/disjointWith/1 | interface.validation.disjoint_violation /interfaces/1/disjointWith/2
    ");
}

#[test]
fn inheritance_models() {
    use hegel::generators::integers;

    hegel::Hegel::new(|tc| {
        let size = usize::from(tc.draw(integers::<u8>().min_value(1).max_value(10)));
        let flags = (0..size).map(|_| tc.draw(integers::<u8>().min_value(0).max_value(1)) == 1).collect::<Vec<_>>();
        let mut previous = None;
        let definitions = flags.iter().enumerate().map(|(index, protected)| {
            let name = format!("test.Level{index}");
            let mut def = json!({"name":name,"properties":[{"id":"system","type":{"kind":"integer"},"protected":protected}]});
            if let Some(parent) = previous.replace(name) {
                def["extends"] = json!(parent);
            }
            def
        }).collect::<Vec<_>>();
        let candidate = layer(json!({"objectTypes":definitions}));
        let context = EntityContext {base: EntityModel::EMPTY, tenant: None, catalog: &[], registry: &BTreeSet::new()};
        assert_eq!(check_entity_model(&candidate.model(), &context), []);
        let effective = effective_object_types(&candidate.model(), &context).expect("effective views");
        let mut protected = false;
        for (index, flag) in flags.into_iter().enumerate() {
            protected |= flag;
            let (view, _) = effective.get(&index).expect("type view");
            assert_eq!(view.property("system").expect("property").protected(), protected);
        }

        let mut expected = Vec::new();
        let mut interfaces = Vec::new();
        for index in 0..size {
            let mask = tc.draw(integers::<u16>());
            let declared = match tc.draw(integers::<u8>().min_value(0).max_value(2)) {
                0 => None, 1 => Some(false), _ => Some(true),
            };
            let parents = (0..index).filter(|parent| mask & (1 << parent) != 0).collect::<Vec<_>>();
            let mut def = json!({"name":format!("test.Node{index}"),"extends":parents.iter().map(|parent| format!("test.Node{parent}")).collect::<Vec<_>>()});
            if let Some(happening) = declared {
                def["role"] = json!(if happening {"happening"} else {"thing"});
            }
            let roles = parents.iter().map(|parent| expected.get(*parent).copied().flatten().and_then(Result::ok)).collect::<Option<BTreeSet<_>>>();
            expected.push(roles.map(|roles| {
                if roles.len() > 1 {
                    Err("core.graph.role_conflict")
                } else if let Some(inherited) = roles.first() {
                    if declared.is_some_and(|role| role != *inherited) { Err("core.graph.role_mismatch") } else { Ok(*inherited) }
                } else {
                    Ok(declared.unwrap_or(false))
                }
            }));
            interfaces.push(def);
        }
        let doc = json!({"interfaces":interfaces});
        let found = run(&layer(doc.clone()), &Layer::default(), None);
        assert!(found.iter().all(|(_, ptr)| doc.pointer(ptr).is_some()));
        assert_eq!(found.iter().map(|(code, _)| code.as_str()).collect::<Vec<_>>(),
            expected.into_iter().flatten().filter_map(Result::err).collect::<Vec<_>>());
    }).settings(hegel::Settings::new().test_cases(64).derandomize(true).database(None)).run();
}
