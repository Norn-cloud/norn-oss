#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! `check_object_type_defs`: the object-type fixtures are
//! valid against the property-type fixture catalog, and every diagnostic
//! code has a negative case.

use std::collections::BTreeSet;

use norn_checker::entity_scopes::ScopedView;
use norn_checker::{
    DiagnosticSeverity, EntityContext, EntityModel, Span, check_entity_model,
    check_object_type_defs, object_types::codes, property_types::codes as property_codes,
};
use norn_ir::{ObjectTypeDef, PropertyTypeDef, PropertyTypeName};

#[path = "support/model_codes.rs"]
mod model_codes;
use model_codes::MODEL_CODES;

macro_rules! property_type {
    ($kind:literal) => {
        include_str!(concat!(
            "../../../fixtures/ir/entity-v2/property-types/",
            $kind,
            ".property-type.json"
        ))
    };
}

macro_rules! object_type {
    ($name:literal) => {
        include_str!(concat!(
            "../../../fixtures/ir/entity-v2/object-types/",
            $name,
            ".object-type.json"
        ))
    };
}

const CATALOG: [&str; 10] = [
    property_type!("text"),
    property_type!("integer"),
    property_type!("decimal"),
    property_type!("boolean"),
    property_type!("timestamp"),
    property_type!("date"),
    property_type!("duration"),
    property_type!("enum"),
    property_type!("json-ext"),
    property_type!("ref"),
];

fn registry() -> BTreeSet<PropertyTypeName> {
    BTreeSet::from([PropertyTypeName("iso4217.currency_code".to_owned())])
}

fn catalog() -> Vec<PropertyTypeDef> {
    CATALOG
        .iter()
        .map(|source| serde_json::from_str(source).expect("property type fixture decodes"))
        .collect()
}

fn findings(value: &serde_json::Value) -> Vec<(String, String)> {
    let defs: Vec<ObjectTypeDef> =
        serde_json::from_str(&value.to_string()).expect("object types decode");
    crate::checker_fixture::code_pointers(check_object_type_defs(&defs, &catalog(), &registry()))
}

/// One object type `test.Thing` with these properties and keys.
fn thing(properties: &serde_json::Value, identity: &serde_json::Value) -> serde_json::Value {
    serde_json::json!([{ "name": "test.Thing", "properties": properties, "identity": identity }])
}

fn naming_series_thing(series: serde_json::Value) -> serde_json::Value {
    let mut value = thing(
        &serde_json::json!([
            { "id": "number", "type": { "kind": "text" } },
            { "id": "company", "type": { "kind": "text" } }
        ]),
        &serde_json::json!([{ "name": "primary", "properties": ["number"] }]),
    );
    value[0]["identity"][0]["namingSeries"] = series;
    value
}

/// One property of `test.Thing` with this type, extra members merged in.
fn with_property(
    property_type: &serde_json::Value,
    extra: &serde_json::Value,
) -> serde_json::Value {
    let mut property = serde_json::json!({ "id": "value", "type": property_type });
    for (key, value) in extra.as_object().expect("extra is an object") {
        property[key] = value.clone();
    }
    thing(&serde_json::json!([property]), &serde_json::json!([]))
}

fn inherited_identity_definitions() -> Vec<ObjectTypeDef> {
    let mut root: ObjectTypeDef =
        serde_json::from_str(object_type!("sku")).expect("typed source fixture");
    root.name = norn_ir::ObjectTypeName("identity.Root".to_owned());
    root.properties
        .retain(|property| property.id.as_str() == "sku_code");
    root.properties[0].property_type = norn_ir::PropertyType::Text { format: None };
    root.links.clear();
    let mut child = root.clone();
    child.name = norn_ir::ObjectTypeName("identity.Child".to_owned());
    child.extends = Some(root.name.clone());
    child.properties.clear();
    child.identity.clear();
    let mut sibling = child.clone();
    sibling.name = norn_ir::ObjectTypeName("identity.Sibling".to_owned());
    vec![root, child, sibling]
}

/// ID-COLLISION admission: sibling keys retain their declaring root and ordered normalization.
#[test]
fn id_collision_admission_preserves_inherited_key_root_and_normalization() {
    let definitions = inherited_identity_definitions();
    assert_eq!(
        check_object_type_defs(&definitions, &[], &BTreeSet::new()),
        []
    );
    let template: norn_ir::ArtifactEnvelope = serde_json::from_str(include_str!(
        "../../../fixtures/ir/entity-v2/artifact-set/retail-sku.entity.json"
    ))
    .expect("artifact fixture");
    let artifacts = definitions
        .iter()
        .map(|definition| {
            let mut artifact = template.clone();
            artifact.artifact_id = format!("{}.entity", definition.name.as_str());
            artifact.namespace = "identity".to_owned();
            artifact.payload = norn_ir::ArtifactPayload::Entity(
                serde_json::from_value(
                    serde_json::to_value(norn_ir::EntityRootV2 {
                        entity_version: norn_ir::EntityIrVersion::V2_0,
                        object_type: definition.clone(),
                        mutation_authority: None,
                        extensions: None,
                    })
                    .expect("typed payload"),
                )
                .expect("entity payload"),
            );
            artifact
        })
        .collect::<Vec<_>>();
    let catalog = ScopedView::uniform(&artifacts, &BTreeSet::new()).into_catalog();
    for name in ["identity.Root", "identity.Child", "identity.Sibling"] {
        let object = catalog
            .object_type_named(name)
            .expect("known type")
            .expect("admitted type");
        assert_eq!(object.keys.len(), 1);
        let key = &object.keys[0];
        assert_eq!(key.declared_by, definitions[0].name);
        assert_eq!(key.name.as_str(), "primary");
        assert_eq!(key.components, definitions[0].identity[0].properties);
        assert_eq!(
            key.normalize[&key.components[0]],
            vec![
                norn_ir::Normalization::Trim,
                norn_ir::Normalization::Uppercase
            ]
        );
        let input = serde_json::json!({"sku_code": " aBc "});
        assert_eq!(
            key.value(object, input.as_object().expect("object")),
            Some(vec![norn_checker::KeyComponent::Text("ABC".to_owned())])
        );
        assert_eq!(input["sku_code"], " aBc ");
    }
}

/// ID-COLLISION admission retains its public declaration codes; occupancy is checked at commit.
#[test]
fn id_collision_admission_refuses_inherited_key_redeclaration_with_stable_codes() {
    let mut definitions = inherited_identity_definitions();
    let inherited = definitions[0].identity[0].clone();
    definitions[1].identity.push(inherited);
    for steps in [
        vec![
            norn_ir::Normalization::Trim,
            norn_ir::Normalization::Uppercase,
        ],
        vec![norn_ir::Normalization::Lowercase],
    ] {
        definitions[1].identity[0]
            .rule
            .as_mut()
            .expect("declared rule")
            .normalize[0]
            .steps = steps;
        let findings = check_object_type_defs(&definitions, &[], &BTreeSet::new());
        assert!(findings.iter().any(|finding| {
            finding.code.as_str() == codes::DUPLICATE_KEY_NAME
                && finding
                    .span
                    .as_ref()
                    .is_some_and(|span| span.pointer == "/1/identity/0/name")
        }));
        assert!(
            findings
                .iter()
                .all(|finding| finding.code.as_str() != norn_checker::IDENTITY_COLLISION)
        );
    }
}

#[test]
fn object_type_diagnostic_matrix() {
    use crate::checker_fixture::diagnostic_cases;
    use serde_json::json;

    let text = serde_json::json!({ "kind": "text" });
    let invalid_series_timezone = naming_series_thing(
        json!({"pattern": "PO-{company}-{YYYY}{MM}{DD}-{#####}", "timezone": "Mars/Phobos", "scopeFields": ["company"], "resetPolicy": "day", "gapPolicy": "gapless_within_commit"}),
    );
    let derived = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":2},
        "op":{"kind":"const","value":{"kind":"text","value":"-x"}}}],"result":0}});
    let cases = diagnostic_cases! {
        codes::INVALID_COMPUTED, "/0/properties/0/computed" => with_property(&text, &json!({"computed":derived,"constraints":{"minLength":3}}));
        codes::INVALID_COMPUTED, "/0/properties/0/computed" => with_property(&text, &json!({"computed":derived,"constraints":{"maxLength":1}}));
        codes::INVALID_COMPUTED, "/0/properties/0/computed" => with_property(&text, &json!({"computed":derived,"constraints":{"pattern":"^[a-z]+$"}}));
        codes::INVALID_COMPUTED, "/0/properties/0/computed" => with_property(&json!({"kind":"text","format":"uuid"}), &json!({"computed":derived}));
        codes::INVALID_NAME, "/0/name" => json!([{ "name": "test.thing" }]);
        codes::DUPLICATE_NAME, "/1/name" => json!([{ "name": "test.Thing" }, { "name": "test.Thing" }]);
        codes::INVALID_PROPERTY_ID, "/0/properties/0/id" => thing(&json!([{ "id": "Value", "type": text }]), &json!([]));
        codes::DUPLICATE_PROPERTY_ID, "/0/properties/1/id" => thing(&json!([{ "id": "value", "type": text }, { "id": "value", "type": text }]), &json!([]));
        codes::INVALID_KEY_NAME, "/0/identity/0/name" => thing(&json!([{ "id": "value", "type": text }]), &json!([{ "name": "Primary", "properties": ["value"] }]));
        codes::DUPLICATE_KEY_NAME, "/0/identity/1/name" => thing(&json!([{ "id": "a", "type": text }, { "id": "b", "type": text }]), &json!([{ "name": "primary", "properties": ["a"] }, { "name": "primary", "properties": ["b"] }]));
        codes::EMPTY_KEY, "/0/identity/0/properties" => thing(&json!([]), &json!([{ "name": "primary", "properties": [] }]));
        codes::UNKNOWN_KEY_PROPERTY, "/0/identity/0/properties/1" => thing(&json!([{ "id": "a", "type": text }]), &json!([{ "name": "primary", "properties": ["a", "b"] }]));
        codes::DUPLICATE_KEY_COMPONENT, "/0/identity/0/properties/1" => thing(&json!([{ "id": "a", "type": text }]), &json!([{ "name": "primary", "properties": ["a", "a"] }]));
        codes::INADMISSIBLE_KEY_KIND, "/0/identity/0/properties/0" => thing(&json!([{ "id": "a", "type": { "kind": "json-ext" } }]), &json!([{ "name": "primary", "properties": ["a"] }]));
        codes::NULLABLE_KEY_COMPONENT, "/0/identity/0/properties/0" => thing(&json!([{ "id": "a", "type": text, "constraints": { "nullable": true } }]), &json!([{ "name": "primary", "properties": ["a"] }]));
        codes::COMPUTED_KEY_COMPONENT, "/0/identity/0/properties/0" => thing(&json!([{ "id": "a", "type": text, "constraints": { "maxLength": 8 } }, { "id": "b", "type": text, "constraints": { "maxLength": 10 }, "computed": crate::ir_fixture::computed_program("text-a-plus-suffix") }]), &json!([{ "name": "primary", "properties": ["b"] }]));
        codes::REDUNDANT_KEY, "/0/identity/1/properties" => thing(&json!([{ "id": "a", "type": text }, { "id": "b", "type": text }]), &json!([{ "name": "primary", "properties": ["a", "b"] }, { "name": "reversed", "properties": ["b", "a"] }]));
        codes::EMPTY_IDENTITY_RULE, "/0/identity/0/rule" => thing(&json!([{ "id": "a", "type": text }]), &json!([{ "name": "primary", "properties": ["a"], "rule": {} }]));
        codes::NORMALIZATION_NOT_IN_KEY, "/0/identity/0/rule/normalize/0/property" => thing(&json!([{ "id": "a", "type": text }, { "id": "b", "type": text }]), &json!([{ "name": "primary", "properties": ["a"], "rule": { "normalize": [{ "property": "b", "steps": ["trim"] }] } }]));
        codes::DUPLICATE_NORMALIZATION, "/0/identity/0/rule/normalize/1/property" => thing(&json!([{ "id": "a", "type": text }]), &json!([{ "name": "primary", "properties": ["a"], "rule": { "normalize": [{ "property": "a", "steps": ["trim"] }, { "property": "a", "steps": ["lowercase"] }] } }]));
        codes::EMPTY_NORMALIZATION, "/0/identity/0/rule/normalize/0/steps" => thing(&json!([{ "id": "a", "type": text }]), &json!([{ "name": "primary", "properties": ["a"], "rule": { "normalize": [{ "property": "a", "steps": [] }] } }]));
        codes::NORMALIZATION_NOT_APPLICABLE, "/0/identity/0/rule/normalize/0/property" => thing(&json!([{ "id": "a", "type": { "kind": "ref", "name": "inventory.reorder_quantity" } }]), &json!([{ "name": "primary", "properties": ["a"], "rule": { "normalize": [{ "property": "a", "steps": ["trim"] }] } }]));
        codes::INVALID_MATCH_POLICY, "/0/identity/0/rule/matchPolicy" => thing(&json!([{ "id": "a", "type": text }]), &json!([{ "name": "primary", "properties": ["a"], "rule": { "matchPolicy": "Party Email" } }]));
        codes::INVALID_NAMING_SERIES, "/0/identity/0/namingSeries/timezone" => invalid_series_timezone;
        codes::DEFAULT_TYPE_MISMATCH, "/0/properties/0/default" => with_property(&json!({ "kind": "decimal", "scale": 2 }), &json!({ "default": 1.5 }));
        codes::DEFAULT_OUT_OF_RANGE, "/0/properties/0/default" => with_property(&json!({ "kind": "integer" }), &json!({ "default": "9223372036854775808" }));
        codes::DEFAULT_OUT_OF_RANGE, "/0/properties/0/default" => with_property(&json!({"kind":"decimal","scale":1}), &json!({"default":"7922816251426433759354395034"}));
        property_codes::BOUND_OUT_OF_RANGE, "/0/properties/0/constraints/max" => with_property(&json!({"kind":"decimal","scale":1}), &json!({"constraints":{"max":"7922816251426433759354395034"}}));
        codes::DEFAULT_VIOLATES_CONSTRAINT, "/0/properties/0/default" => with_property(&json!({ "kind": "ref", "name": "inventory.reorder_quantity" }), &json!({ "default": "0" }));
        codes::DEFAULT_UNCHECKED, "/0/properties/0/default" => with_property(&json!({ "kind": "ref", "name": "commerce.price_currency" }), &json!({ "default": "EGP" }));
        codes::COMPUTED_WITH_DEFAULT, "/0/properties/0/default" => with_property(&json!({ "kind": "integer" }), &json!({ "computed": crate::ir_fixture::computed_program("int-one-plus-one"), "default": "2" }));
        codes::EMPTY_COMPUTED, "/0/properties/0/computed" => with_property(&json!({ "kind": "integer" }), &json!({ "computed": crate::ir_fixture::computed_program("empty") }));
        codes::INVALID_COMPUTED, "/0/properties/0/computed" => with_property(&json!({ "kind": "integer" }), &json!({ "computed": crate::ir_fixture::computed_program("invalid-result") }));
        property_codes::UNKNOWN_REF, "/0/properties/0/type/name" => with_property(&json!({ "kind": "ref", "name": "commerce.missing" }), &json!({}));
        property_codes::SCALE_OUT_OF_RANGE, "/0/properties/0/type/scale" => with_property(&json!({ "kind": "decimal", "scale": 29 }), &json!({}));
        property_codes::CONSTRAINT_NOT_APPLICABLE, "/0/properties/0/constraints/pattern" => with_property(&json!({ "kind": "ref", "name": "inventory.net_weight" }), &json!({ "constraints": { "pattern": "^x$" } }));
    };
    let budget_defs: Vec<ObjectTypeDef> = (0..4_097)
        .map(|index| {
            serde_json::from_value(serde_json::json!({
                "name": format!("test.T{index:04}"), "extends": "test.T0000",
            }))
            .expect("budget negative case decodes")
        })
        .collect();
    let budget_registry = registry();
    let budget_findings = check_entity_model(
        &EntityModel {
            object_types: &budget_defs,
            ..EntityModel::EMPTY
        },
        &EntityContext {
            catalog: &[],
            registry: &budget_registry,
            base: EntityModel::EMPTY,
            tenant: None,
        },
    );
    assert_eq!(budget_findings.len(), 1);
    let budget_finding = budget_findings.first().expect("observed budget refusal");
    assert_eq!(
        budget_finding.code.as_str(),
        "object_type.validation.inheritance_budget_exhausted"
    );
    assert_eq!(budget_finding.severity, DiagnosticSeverity::Error);
    assert_eq!(budget_finding.span, Some(Span::pointer("/objectTypes")));
    assert!(
        budget_finding
            .message
            .contains("catalog validation stopped before ancestry resolution")
    );
    let covered: BTreeSet<&str> = cases
        .iter()
        .map(|(code, _, _)| *code)
        .chain(std::iter::once(budget_finding.code.as_str()))
        .collect();
    let registered: BTreeSet<&str> = norn_checker::codes::REGISTRY
        .iter()
        .map(|entry| entry.code)
        .filter(|code| code.starts_with("object_type.") && !MODEL_CODES.contains(code))
        .collect();
    assert!(
        registered.is_subset(&covered),
        "uncovered codes: {:?}",
        registered.difference(&covered).collect::<Vec<_>>()
    );
    for (code, pointer, value) in cases {
        assert_eq!(
            findings(&value),
            vec![(code.to_owned(), pointer.to_owned())],
            "{value}"
        );
    }
}

/// A naming series with this pattern; `scoped` scopes it by `company`.
fn series(pattern: &str, scoped: bool, reset: &str, gap: &str) -> serde_json::Value {
    let mut series = serde_json::json!({
        "pattern": pattern, "timezone": "UTC", "resetPolicy": reset, "gapPolicy": gap
    });
    if scoped {
        series["scopeFields"] = serde_json::json!(["company"]);
    }
    series
}

/// `test.Base` keyed by a `number` series (with a `company` property when
/// `company`), and `test.Child` extending it with `child` properties.
fn inherited_series(
    series: serde_json::Value,
    company: bool,
    child: serde_json::Value,
) -> serde_json::Value {
    let mut properties = vec![serde_json::json!({ "id": "number", "type": { "kind": "text" } })];
    if company {
        properties.push(serde_json::json!({ "id": "company", "type": { "kind": "text" } }));
    }
    let mut value = serde_json::json!([
        {
            "name": "test.Base",
            "properties": properties,
            "identity": [{ "name": "primary", "properties": ["number"] }]
        },
        { "name": "test.Child", "extends": "test.Base" }
    ]);
    value[0]["identity"][0]["namingSeries"] = series;
    value[1]["properties"] = child;
    value
}
