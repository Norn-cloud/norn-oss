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
    EntityContext, EntityModel, check_entity_model, check_object_type_defs, effective_object_types,
    interfaces::codes as interface_codes, object_types::codes,
};
use norn_ir::{
    ExtensionNamespace, InterfaceDef, ObjectTypeDef, ObjectTypeExtension, PropertyTypeDef,
    PropertyTypeName,
};
use norn_testkit::{expect_test::expect, hegel};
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
    let fields = findings
        .iter()
        .map(|(code, pointer)| format!("{code} {pointer}"))
        .collect::<Vec<_>>();
    format!(
        "{label}: {}\n",
        if fields.is_empty() {
            "clean".to_owned()
        } else {
            fields.join(" | ")
        }
    )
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
        codes::OVERRIDE_COMPUTED, "/objectTypes/0/properties/0" => one_object(json!({ "name": "test.Sub", "extends": "crm.Customer", "properties": [{ "id": "tier", "type": ir::enum_type(&["gold"]), "computed": "'gold'" }] }));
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
        codes::INVALID_INVARIANT_ID, "/objectTypes/0/invariants/0/id" => one_object(json!({ "name": "test.Thing", "invariants": [{ "id": "Positive", "expression": "true", "message": "m" }] }));
        codes::DUPLICATE_INVARIANT_ID, "/objectTypes/0/invariants/0/id" => one_object(json!({ "name": "test.Sub", "extends": "commerce.SalesOrder", "invariants": [{ "id": "non_negative_total", "expression": "self.total >= 1", "message": "m" }] }));
        codes::EMPTY_INVARIANT_EXPRESSION, "/objectTypes/0/invariants/0/expression" => one_object(json!({ "name": "test.Thing", "invariants": [{ "id": "positive", "expression": " ", "message": "m" }] }));
        codes::INVALID_INVARIANT_EXPRESSION, "/objectTypes/0/invariants/0/expression" => one_object(json!({ "name": "test.Thing", "invariants": [{ "id": "positive", "expression": "self.total >=", "message": "m" }] }));
        codes::EMPTY_INVARIANT_MESSAGE, "/objectTypes/0/invariants/0/message" => one_object(json!({ "name": "test.Thing", "invariants": [{ "id": "positive", "expression": "true", "message": "" }] }));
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

const TENANT_DIAGNOSTICS: norn_testkit::expect_test::Expect = expect![[r"
        registry: clean
        tenant: clean
        foreign tenant: object_type.validation.tenant_type_outside_namespace /objectTypes/0/name | object_type.validation.unnamespaced_member /objectTypes/0/properties/1/id | object_type.validation.extension_namespace_mismatch /extensions/0/namespace
        missing base: object_type.validation.unknown_supertype /objectTypes/0/extends | object_type.validation.unnamespaced_member /objectTypes/0/properties/0/id | object_type.validation.unknown_extension_target /extensions/0/target
        cycle members: object_type.validation.inheritance_cycle /objectTypes/0/extends | object_type.validation.inheritance_cycle /objectTypes/1/extends
        narrow enum with inherited default: object_type.validation.default_type_mismatch /objectTypes/0/properties/0
        narrow enum with replacement default: clean
        default below interface bound: object_type.validation.default_violates_constraint /objectTypes/0/properties/0/default
        default above inherited bound: object_type.validation.default_violates_constraint /objectTypes/0/properties/0/default
        inherited interface conflict: object_type.validation.interface_requirement_conflict /objectTypes/0/implements/0
        add inherited key: clean
        redeclare inherited key: object_type.validation.duplicate_key_name /objectTypes/0/identity/0/name | object_type.validation.redundant_key /objectTypes/0/identity/0/properties
        redundant inherited key: object_type.validation.redundant_key /objectTypes/0/identity/0/properties
        inherited default violates interface: object_type.validation.default_violates_constraint /objectTypes/1/implements/0
        extension inherited by key: clean
        extension inverse reaches subtype: object_type.validation.member_id_conflict /objectTypes/0/properties/0/id
        extension link shadows property: object_type.validation.extension_shadows_member /extensions/1/links/0/id
        inverse on subtype: object_type.validation.member_id_conflict /objectTypes/0/properties/0/id
        inverse on descendant interface: object_type.validation.member_id_conflict /objectTypes/0/links/0/inverse
        undefined ledger properties: object_type.validation.invalid_accounting_leg_declaration /objectTypes/0/accountingLeg/journalIdProperty | object_type.validation.invalid_accounting_leg_declaration /objectTypes/0/accountingLeg/legProperty
        wrong ledger kinds: object_type.validation.invalid_accounting_leg_declaration /objectTypes/0/accountingLeg/journalIdProperty | object_type.validation.invalid_accounting_leg_declaration /objectTypes/0/accountingLeg/legProperty
        nullable ledger properties: object_type.validation.invalid_accounting_leg_declaration /objectTypes/0/accountingLeg/journalIdProperty | object_type.validation.invalid_accounting_leg_declaration /objectTypes/0/accountingLeg/legProperty
        valid ledger: clean
        tenant narrows link: clean
        tenant widens multiplicity: object_type.validation.link_override_widens_cardinality /objectTypes/0/links/0/cardinality
        tenant drops required link: object_type.validation.link_override_widens_cardinality /objectTypes/0/links/0/cardinality
        tenant widens link target: object_type.validation.link_override_target_mismatch /objectTypes/0/links/0/target
        tenant extension link is local: object_type.validation.unnamespaced_member /extensions/0/links/0/id
        tenant invariant and inverse are local: object_type.validation.unnamespaced_member /objectTypes/0/links/0/inverse | object_type.validation.unnamespaced_member /objectTypes/0/invariants/0/id
        forward and bracket link reads: object_type.validation.invalid_invariant_expression /objectTypes/0/invariants/0/expression | object_type.validation.invalid_invariant_expression /objectTypes/0/invariants/1/expression
        inverse link read: object_type.validation.invalid_invariant_expression /objectTypes/0/invariants/0/expression
        dynamic member access: object_type.validation.invalid_invariant_expression /objectTypes/0/invariants/0/expression
        registry invariant uses reserved separator: object_type.validation.reserved_member_separator /objectTypes/0/invariants/0/id
        bare array: object_type.validation.unknown_link_target /1/links/1/target
    "]];

#[test]
fn tenant_and_inheritance_diagnostics() {
    let base = base();
    let tenant = Layer {
        object_types: fixtures!("object-types"; "acme-wholesale-customer.object-type"),
        extensions: fixtures!("extensions"; "acme-customer.extension"),
        ..Layer::default()
    };
    let referrals = Layer {
        extensions: fixtures!("extensions"; "acme-customer-referrals.extension"),
        ..Layer::default()
    };
    assert_eq!(run(&referrals, &base, Some("acme")), []);
    assert_eq!(
        norn_checker::check_property_type_defs(&catalog(), &registry()),
        []
    );
    let mut table = [
        ("registry", run(&base, &Layer::default(), None)),
        ("tenant", run(&tenant, &base, Some("acme"))),
        ("foreign tenant", run(&tenant, &base, Some("globex"))),
        (
            "missing base",
            run(&tenant, &Layer::default(), Some("acme")),
        ),
    ]
    .into_iter()
    .map(|(label, findings)| row(label, &findings))
    .collect::<Vec<_>>();
    macro_rules! cases {
        ($($label:literal $tenant:expr => $input:expr;)*) => {
            $(table.push(row($label, &run(&layer($input), &base, $tenant)));)*
        };
    }
    let member = ir::primitive_property("code", "text");
    let customer = |extra: Value| {
        let mut subtype = json!({"name":"test.Sub", "extends":"crm.Customer"});
        subtype
            .as_object_mut()
            .expect("subtype")
            .extend(extra.as_object().expect("subtype overrides").clone());
        json!({"objectTypes":[subtype]})
    };
    let tenant_link = |target, to, required| {
        json!({"objectTypes":[{
            "name":"acme.RushOrder", "extends":"commerce.SalesOrder",
            "links":[{"id":"customer", "target":target, "cardinality":{"to":to,"from":"many","required":required}}]
        }]})
    };
    let ledger = |journal, leg, nullable| {
        json!({"objectTypes":[{
            "name":"ledger.Entry", "accountingLeg":{"journalIdProperty":"journal_id","legProperty":"leg"},
            "properties":[{"id":"journal_id","type":{"kind":journal},"constraints":{"nullable":nullable}},
                          {"id":"leg","type":{"kind":leg},"constraints":{"nullable":nullable}}]
        }]})
    };
    let tenant_scope = Some("acme");
    cases! {
        "cycle members" None => json!({"objectTypes":[{"name":"test.A","extends":"test.B"}, {"name":"test.B","extends":"test.A"}, {"name":"test.C","extends":"test.A"}]});
        "narrow enum with inherited default" None => customer(json!({"properties":[ir::property("tier", ir::enum_type(&["gold"]))]}));
        "narrow enum with replacement default" None => customer(json!({"properties":[{"id":"tier","type":ir::enum_type(&["gold"]),"default":"gold"}]}));
        "default below interface bound" None => json!({"objectTypes":[{"name":"test.Thing","implements":["party.Party"],"properties":[{"id":"display_name","type":{"kind":"text"},"default":""},ir::primitive_property("email","text")]}]});
        "default above inherited bound" None => customer(json!({"properties":[{"id":"display_name","type":{"kind":"text"},"default":"x".repeat(121)}]}));
        "inherited interface conflict" None => json!({"interfaces":[ir::object_type("test.Numbered",json!([ir::primitive_property("display_name","integer")]))],"objectTypes":[{"name":"test.Sub","extends":"crm.KeyAccount","implements":["test.Numbered"]}]});
        "add inherited key" None => json!({"objectTypes":[{"name":"test.Sub","extends":"crm.KeyAccount","identity":[ir::object_type("by_manager",json!(["account_manager","customer_number"]))]}]});
        "redeclare inherited key" None => customer(json!({"identity":[ir::object_type("primary",json!(["customer_number"]))]}));
        "redundant inherited key" None => customer(json!({"identity":[ir::object_type("by_number",json!(["customer_number"]))]}));
        "inherited default violates interface" None => json!({"interfaces":[{"name":"test.Coded","properties":[{"id":"code","type":{"kind":"text"},"constraints":{"minLength":3}}]}],"objectTypes":[{"name":"test.Base","properties":[{"id":"code","type":{"kind":"text"},"default":"x"}]},{"name":"test.Child","extends":"test.Base","implements":["test.Coded"]}]});
        "extension inherited by key" tenant_scope => json!({"extensions":tenant.extensions,"objectTypes":[{"name":"acme.Flagship","extends":"crm.KeyAccount","identity":[ir::object_type("by_points",json!(["customer_number","acme__loyalty_points"]))]}]});
        "extension inverse reaches subtype" tenant_scope => json!({"extensions":referrals.extensions,"objectTypes":[{"name":"acme.Flagship","extends":"crm.KeyAccount","properties":[ir::primitive_property("acme__referrals","integer")]}]});
        "extension link shadows property" tenant_scope => json!({"extensions":[tenant.extensions.first().expect("tenant extension"),json!({"namespace":"acme","target":"crm.Customer","links":[ir::link("acme__loyalty_points","crm.Customer","one","many")]})]});
        "inverse on subtype" None => customer(json!({"properties":[ir::primitive_property("orders","text")]}));
        "inverse on descendant interface" None => json!({"interfaces":[{"name":"test.Parent"},{"name":"test.Child","extends":["test.Parent"],"properties":[member]}],"objectTypes":[{"name":"test.Owner","links":[{"id":"owner","target":"test.Parent","cardinality":{"to":"one","from":"many"},"inverse":"code"}]}]});
        "undefined ledger properties" None => json!({"objectTypes":[{"name":"ledger.Entry","accountingLeg":{"journalIdProperty":"journal_id","legProperty":"leg"}}]});
        "wrong ledger kinds" None => ledger("integer", "text", false);
        "nullable ledger properties" None => ledger("text", "json-ext", true);
        "valid ledger" None => ledger("text", "json-ext", false);
        "tenant narrows link" tenant_scope => tenant_link("crm.KeyAccount", "one", true);
        "tenant widens multiplicity" tenant_scope => tenant_link("crm.Customer", "many", true);
        "tenant drops required link" tenant_scope => tenant_link("crm.Customer", "one", false);
        "tenant widens link target" tenant_scope => tenant_link("hr.Employee", "one", true);
        "tenant extension link is local" tenant_scope => json!({"extensions":[{"namespace":"acme","target":"crm.Customer","links":[ir::link("referrer","crm.Customer","one","many")]}]});
        "tenant invariant and inverse are local" tenant_scope => json!({"objectTypes":[{"name":"acme.RushOrder","extends":"commerce.SalesOrder","links":[{"id":"acme__courier","target":"hr.Employee","cardinality":{"to":"one","from":"many"},"inverse":"rush_orders"}],"invariants":[ir::invariant("rush_total","self.total > 0","m")]}]});
        "forward and bracket link reads" None => json!({"objectTypes":[{"name":"test.Node","properties":[ir::primitive_property("total","integer")],
            "links":[ir::link("children","test.Node","many","many")],"invariants":[
                ir::invariant("forward","len(self.children) <= 1","m"),ir::invariant("bracket","len(self['children']) <= 1","m"),ir::invariant("positive","self.total > 0","m")]}]});
        "inverse link read" None => customer(json!({"invariants":[ir::invariant("inverse","len(self.orders) <= 1","m")]}));
        "dynamic member access" None => json!({"objectTypes":[{"name":"test.Node","properties":[member],
            "invariants":[ir::invariant("dynamic","self[self.code] == true","m")]}]});
        "registry invariant uses reserved separator" None => json!({"objectTypes":[{"name":"test.Thing","invariants":[ir::invariant("acme__rule","true","m")]}]});
    }

    table.push(bare_array_diagnostic());
    TENANT_DIAGNOSTICS.assert_eq(&table.concat());
}

fn bare_array_diagnostic() -> String {
    let array = layer(
        json!({"objectTypes":[{"name":"test.Owner"},{"name":"test.Pet","links":[ir::link("known","test.Owner","one","many"),ir::link("missing","test.Missing","one","many")]}]}),
    );
    row(
        "bare array",
        &code_pointers(check_object_type_defs(
            &array.object_types,
            &[],
            &BTreeSet::new(),
        )),
    )
}

const INTERFACE_GRAPH_DIAGNOSTICS: norn_testkit::expect_test::Expect = expect![[r"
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
        separate implementors: clean
        disjoint direct: interface.validation.disjoint_violation /objectTypes/0/implements
        disjoint symmetric: interface.validation.disjoint_violation /objectTypes/0/implements
        disjoint through interface: interface.validation.disjoint_violation /objectTypes/0/implements
        disjoint through supertype: interface.validation.disjoint_violation /objectTypes/1/implements
        disjoint parents reported once: interface.validation.disjoint_violation /interfaces/2/extends
        self disjoint reported once: interface.validation.disjoint_violation /interfaces/1/disjointWith/0
        invalid disjoint declarations: interface.validation.disjoint_violation /interfaces/1/disjointWith/0 | interface.validation.disjoint_violation /interfaces/1/disjointWith/1 | interface.validation.disjoint_violation /interfaces/1/disjointWith/2
    "]];

#[test]
fn interface_graph_diagnostics() {
    let base = base();
    let check = |label, interfaces, objects| {
        row(
            label,
            &run(
                &layer(json!({
                    "interfaces":interfaces, "objectTypes":objects
                })),
                &base,
                None,
            ),
        )
    };
    let mut rows = Vec::new();
    let parent = json!({"name":"test.A","properties":[{"id":"code","type":{"kind":"text"},"constraints":{"minLength":3}}],
        "invariants":[ir::invariant("present","self.code != ''","m")]});
    let child = json!({"name":"test.Child","extends":["test.A"],
        "invariants":[ir::invariant("nonempty","self.code != ''","m")]});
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
    INTERFACE_GRAPH_DIAGNOSTICS.assert_eq(&rows.concat());
}

#[test]
fn finite_link_and_invariant_rules() {
    let base = base();
    for to in ["one", "many"] {
        for required in [false, true] {
            for target in ["crm.Customer", "crm.KeyAccount", "hr.Employee"] {
                let findings = run(
                    &layer(
                        json!({"objectTypes":[{"name":"test.Sub","extends":"commerce.SalesOrder",
                    "links":[{"id":"customer","target":target,"cardinality":{"to":to,"from":"many","required":required}}]}]}),
                    ),
                    &base,
                    None,
                );
                let codes: BTreeSet<_> = findings.iter().map(|(code, _)| code.as_str()).collect();
                assert_eq!(
                    codes,
                    [
                        (target == "hr.Employee").then_some(codes::LINK_OVERRIDE_TARGET_MISMATCH),
                        (to == "many" || !required)
                            .then_some(codes::LINK_OVERRIDE_WIDENS_CARDINALITY),
                    ]
                    .into_iter()
                    .flatten()
                    .collect(),
                    "{to}/{target}/{required} {findings:?}"
                );
            }
        }
    }
    for original in [false, true] {
        for replacement in [false, true] {
            let findings = run(
                &layer(json!({"objectTypes":[
                    {"name":"test.Node","links":[{"id":"parent","target":"test.Node","cardinality":{"to":"one","from":"many"},"acyclic":original}]},
                    {"name":"test.Child","extends":"test.Node","links":[{"id":"parent","target":"test.Node","cardinality":{"to":"one","from":"many"},"acyclic":replacement}]}
                ]})),
                &base,
                None,
            );
            assert_eq!(findings.len(), usize::from(original != replacement));
            assert!(
                findings
                    .iter()
                    .all(|(code, ptr)| code == codes::LINK_OVERRIDE_CHANGES_ACYCLIC
                        && ptr.ends_with("/acyclic"))
            );
        }
    }
    let properties = json!([ir::primitive_property("start","date"), ir::primitive_property("end","date"),
        {"id":"utc","type":{"kind":"timestamp","timezone":"utc"}},
        {"id":"offset","type":{"kind":"timestamp","timezone":"offset"}},ir::primitive_property("label","text")]);
    for op in ["<", "<=", ">", ">="] {
        for (left, right, admits) in [
            ("date(self.start)", "date(self.end)", true),
            ("timestamp(self.utc)", "timestamp(self.offset)", true),
            ("date(self.start)", "timestamp(self.utc)", false),
            ("self.start", "self.end", false),
            ("self.utc", "self.offset", false),
            ("self.label", "self.utc", false),
        ] {
            let findings = run(
                &layer(
                    json!({"objectTypes":[{"name":"test.Thing","properties":properties,
                "invariants":[ir::invariant("window",&format!("{left} {op} {right}"),"m")]}]}),
                ),
                &base,
                None,
            );
            assert_eq!(
                findings.len(),
                usize::from(!admits),
                "{left} {op} {right}: {findings:?}"
            );
            assert!(
                findings
                    .iter()
                    .all(|(code, ptr)| code == codes::INVALID_INVARIANT_EXPRESSION
                        && ptr.ends_with("/expression"))
            );
        }
    }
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

#[test]
fn owned_collections_and_resolved_property_rules() {
    let mut base = base();
    let mut rows = Vec::new();
    let collection = |max_rows| {
        json!({"id":"lines", "childType":"test.Line", "rowIdProperty":"row_id",
        "orderingKey":"idx", "cascadeOnParentDelete":true, "maxRows":max_rows})
    };
    let parent = json!({"name":"test.Parent","links":[ir::link("lines","test.Line","many","one")],"ownedCollections":[collection(4)]});
    let line = ir::object_type(
        "test.Line",
        json!([
            ir::primitive_property("row_id", "text"),
            ir::primitive_property("idx", "integer")
        ]),
    );
    for (label, child) in [
        (
            "inherited collection link",
            json!({"name":"test.Sub","extends":"test.Parent","links":[ir::link("lines","test.SubLine","many","one")]}),
        ),
        (
            "inherited collection redeclaration",
            json!({"name":"test.Sub","extends":"test.Parent","ownedCollections":[collection(2)]}),
        ),
    ] {
        let input = layer(
            json!({"objectTypes":[parent,child,line,{"name":"test.SubLine","extends":"test.Line"}]}),
        );
        rows.push(row(label, &run(&input, &base, None)));
        let context = EntityContext {
            base: EntityModel::EMPTY,
            catalog: &[],
            registry: &BTreeSet::new(),
            tenant: None,
        };
        let views =
            effective_object_types(&input.model(), &context).expect("effective collections");
        let collections = &views.get(&1).expect("subtype").0.owned_collections;
        let [lines] =
            <&[_; 1]>::try_from(collections.as_slice()).expect("one effective collection");
        assert_eq!(
            lines.max_rows.0,
            if label.ends_with("redeclaration") {
                2
            } else {
                4
            }
        );
    }
    let installed: Vec<ObjectTypeExtension> = fixtures!("extensions"; "acme-customer.extension");
    base.extensions = installed;
    let input = layer(
        json!({"extensions":[{"namespace":"acme","target":"crm.KeyAccount","properties":[ir::primitive_property("acme__loyalty_points","integer")]}]}),
    );
    rows.push(row(
        "installed extension collision",
        &run(&input, &base, Some("acme")),
    ));

    rows.extend(link_property_diagnostics(&base));
    expect![[r"
        inherited collection link: object_type.validation.invalid_owned_collection /objectTypes/1/links/0/target
        inherited collection redeclaration: object_type.validation.invalid_owned_collection /objectTypes/1/ownedCollections/0/id
        installed extension collision: object_type.validation.extension_shadows_member /extensions/0/properties/0/id
        duplicate link property: object_type.validation.duplicate_property_id /objectTypes/0/links/0/properties/1/id
        reserved link property id: object_type.validation.reserved_member_separator /objectTypes/0/links/0/properties/0/id
        link property default: object_type.validation.default_violates_constraint /objectTypes/0/links/0/properties/0/default
        catalog markings: object_type.validation.link_property_markings_unsupported /objectTypes/0/links/0/properties/0/markings
    "]].assert_eq(&rows.concat());
}

fn link_property_diagnostics(base: &Layer) -> Vec<String> {
    let mut rows = Vec::new();
    let mut catalog = catalog();
    catalog.push(
        serde_json::from_value(
            json!({"name":"test.private_text","type":{"kind":"text"},"markings":["pii.contact"]}),
        )
        .expect("marked catalog property"),
    );
    for (label, properties) in [
        (
            "duplicate link property",
            json!([
                ir::primitive_property("since", "date"),
                ir::primitive_property("since", "date")
            ]),
        ),
        (
            "reserved link property id",
            json!([ir::primitive_property("acme__since", "date")]),
        ),
        (
            "link property default",
            json!([{"id":"weight","type":{"kind":"integer"},"constraints":{"min":"1"},"default":"0"}]),
        ),
        (
            "catalog markings",
            json!([{"id":"email","type":{"kind":"ref","name":"test.private_text"}}]),
        ),
    ] {
        let input = layer(
            json!({"objectTypes":[{"name":"test.Thing","links":[{"id":"owner","target":"crm.Customer","cardinality":{"to":"one","from":"many"},"properties":properties}]}]}),
        );
        let context = EntityContext {
            base: base.model(),
            catalog: &catalog,
            registry: &BTreeSet::new(),
            tenant: None,
        };
        rows.push(row(
            label,
            &code_pointers(check_entity_model(&input.model(), &context)),
        ));
    }
    rows
}

#[test]
fn core_taxonomy_term_and_vocabulary_enum_admit_cleanly() {
    let term: norn_ir::ArtifactEnvelope = serde_json::from_str(include_str!(
        "../../../registry/core/artifacts/core.TaxonomyTerm.entity.json"
    ))
    .expect("core.TaxonomyTerm");
    let vocab: norn_ir::ArtifactEnvelope = serde_json::from_value(
        ir::Envelope::draft("shop.tax_category.entity", "entity", "shop", "Tax category", "0.1.0")
            .scoped(ir::demo_scope())
            .authored(Some("test/vocab.ts"))
            .payload(serde_json::json!({
                "entityVersion": "2.0",
                "propertyTypes": [{"name": "shop.tax_category", "type": {"kind": "enum", "values": [{"value": "standard"}, {"value": "exempt"}]}}]
            })),
    )
    .expect("vocab");
    let sku: norn_ir::ArtifactEnvelope = serde_json::from_value(
        ir::Envelope::draft("shop.Sku.entity", "entity", "shop", "Sku", "0.1.0")
            .scoped(ir::demo_scope())
            .authored(Some("test/sku.ts"))
            .payload(ir::entity(serde_json::json!({
                "name": "shop.Sku",
                "identity": [ir::object_type("primary", serde_json::json!(["id"]))],
                "properties": [ir::primitive_property("id", "text"), {"id": "tax", "type": {"kind": "ref", "name": "shop.tax_category"}}],
                "links": [{"id": "category", "target": "core.TaxonomyTerm", "cardinality": {"to": "one", "from": "many"}}]
            }))),
    )
    .expect("sku");
    let registry = BTreeSet::new();
    let findings = norn_checker::check_artifact_set(
        &[vocab, sku],
        &norn_checker::EntityArtifactSetContext {
            registry: &registry,
            base: &[term],
            tenant: None,
        },
    );
    assert!(
        findings.is_empty(),
        "expected clean admission, got {findings:?}"
    );
}
