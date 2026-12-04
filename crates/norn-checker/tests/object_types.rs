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
    Diagnostic, DiagnosticSeverity, EntityContext, EntityModel, Span, check_entity_model,
    check_object_type_defs, check_property_type_defs, object_types::codes,
    property_types::codes as property_codes,
};
use norn_ir::identifier_limits::MAX_OBJECT_KEY_BYTES;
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

const OBJECT_TYPES: [&str; 3] = [
    object_type!("sku"),
    object_type!("sales-order-line"),
    object_type!("party"),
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
    check_object_type_defs(&defs, &catalog(), &registry())
        .into_iter()
        .map(|Diagnostic { code, span, .. }| {
            (
                code.as_str().to_owned(),
                span.map(|span| span.pointer).unwrap_or_default(),
            )
        })
        .collect()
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

#[test]
fn the_fixtures_are_valid_against_the_fixture_catalog() {
    let catalog = catalog();
    assert_eq!(check_property_type_defs(&catalog, &registry()), Vec::new());
    let defs: Vec<ObjectTypeDef> = OBJECT_TYPES
        .iter()
        .map(|source| serde_json::from_str(source).expect("object type fixture decodes"))
        .collect();
    assert_eq!(
        check_object_type_defs(&defs, &catalog, &registry()),
        Vec::new()
    );
    for def in &defs {
        for property in &def.properties {
            if let Some(computed) = &property.computed {
                norn_expr::Expression::compile(computed.as_str())
                    .unwrap_or_else(|error| panic!("{} compiles: {error}", computed.as_str()));
            }
        }
    }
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
    let invalid_series_timezone = naming_series_thing(serde_json::json!({
        "pattern": "PO-{company}-{YYYY}{MM}{DD}-{#####}",
        "timezone": "Mars/Phobos",
        "scopeFields": ["company"],
        "resetPolicy": "day",
        "gapPolicy": "gapless_within_commit"
    }));
    let cases = diagnostic_cases! {
        codes::INVALID_NAME, "/0/name" => json!([{ "name": "test.thing" }]);
        codes::DUPLICATE_NAME, "/1/name" => json!([{ "name": "test.Thing" }, { "name": "test.Thing" }]);
        codes::INVALID_PROPERTY_ID, "/0/properties/0/id" => thing( &json!([{ "id": "Value", "type": text }]), &json!([]), );
        codes::DUPLICATE_PROPERTY_ID, "/0/properties/1/id" =>
            thing(
                &json!([{ "id": "value", "type": text }, { "id": "value", "type": text }]),
                &json!([]),
            );
        codes::INVALID_KEY_NAME, "/0/identity/0/name" =>
            thing(
                &json!([{ "id": "value", "type": text }]),
                &json!([{ "name": "Primary", "properties": ["value"] }]),
            );
        codes::DUPLICATE_KEY_NAME, "/0/identity/1/name" =>
            thing(
                &json!([{ "id": "a", "type": text }, { "id": "b", "type": text }]),
                &json!([
                    { "name": "primary", "properties": ["a"] },
                    { "name": "primary", "properties": ["b"] }
                ]),
            );
        codes::EMPTY_KEY, "/0/identity/0/properties" => thing( &json!([]), &json!([{ "name": "primary", "properties": [] }]), );
        codes::UNKNOWN_KEY_PROPERTY, "/0/identity/0/properties/1" =>
            thing(
                &json!([{ "id": "a", "type": text }]),
                &json!([{ "name": "primary", "properties": ["a", "b"] }]),
            );
        codes::DUPLICATE_KEY_COMPONENT, "/0/identity/0/properties/1" =>
            thing(
                &json!([{ "id": "a", "type": text }]),
                &json!([{ "name": "primary", "properties": ["a", "a"] }]),
            );
        codes::INADMISSIBLE_KEY_KIND, "/0/identity/0/properties/0" =>
            thing(
                &json!([{ "id": "a", "type": { "kind": "json-ext" } }]),
                &json!([{ "name": "primary", "properties": ["a"] }]),
            );
        codes::NULLABLE_KEY_COMPONENT, "/0/identity/0/properties/0" =>
            thing(
                &json!([{ "id": "a", "type": text, "constraints": { "nullable": true } }]),
                &json!([{ "name": "primary", "properties": ["a"] }]),
            );
        codes::COMPUTED_KEY_COMPONENT, "/0/identity/0/properties/0" =>
            thing(
                &json!([
                    { "id": "a", "type": text },
                    { "id": "b", "type": text, "computed": "self.a + \"-x\"" }
                ]),
                &json!([{ "name": "primary", "properties": ["b"] }]),
            );
        codes::REDUNDANT_KEY, "/0/identity/1/properties" =>
            thing(
                &json!([{ "id": "a", "type": text }, { "id": "b", "type": text }]),
                &json!([
                    { "name": "primary", "properties": ["a", "b"] },
                    { "name": "reversed", "properties": ["b", "a"] }
                ]),
            );
        codes::EMPTY_IDENTITY_RULE, "/0/identity/0/rule" =>
            thing(
                &json!([{ "id": "a", "type": text }]),
                &json!([{ "name": "primary", "properties": ["a"], "rule": {} }]),
            );
        codes::NORMALIZATION_NOT_IN_KEY, "/0/identity/0/rule/normalize/0/property" =>
            thing(
                &json!([{ "id": "a", "type": text }, { "id": "b", "type": text }]),
                &json!([{ "name": "primary", "properties": ["a"],
                    "rule": { "normalize": [{ "property": "b", "steps": ["trim"] }] } }]),
            );
        codes::DUPLICATE_NORMALIZATION, "/0/identity/0/rule/normalize/1/property" =>
            thing(
                &json!([{ "id": "a", "type": text }]),
                &json!([{ "name": "primary", "properties": ["a"],
                    "rule": { "normalize": [
                        { "property": "a", "steps": ["trim"] },
                        { "property": "a", "steps": ["lowercase"] }
                    ] } }]),
            );
        codes::EMPTY_NORMALIZATION, "/0/identity/0/rule/normalize/0/steps" =>
            thing(
                &json!([{ "id": "a", "type": text }]),
                &json!([{ "name": "primary", "properties": ["a"],
                    "rule": { "normalize": [{ "property": "a", "steps": [] }] } }]),
            );
        codes::NORMALIZATION_NOT_APPLICABLE, "/0/identity/0/rule/normalize/0/property" =>
            thing(
                &json!([{ "id": "a", "type": { "kind": "ref", "name": "inventory.reorder_quantity" } }]),
                &json!([{ "name": "primary", "properties": ["a"],
                    "rule": { "normalize": [{ "property": "a", "steps": ["trim"] }] } }]),
            );
        codes::INVALID_MATCH_POLICY, "/0/identity/0/rule/matchPolicy" =>
            thing(
                &json!([{ "id": "a", "type": text }]),
                &json!([{ "name": "primary", "properties": ["a"],
                    "rule": { "matchPolicy": "Party Email" } }]),
            );
        codes::INVALID_NAMING_SERIES, "/0/identity/0/namingSeries/timezone" => invalid_series_timezone;
        codes::DEFAULT_TYPE_MISMATCH, "/0/properties/0/default" =>
            with_property(
                &json!({ "kind": "decimal", "scale": 2 }),
                &json!({ "default": 1.5 }),
            );
        codes::DEFAULT_OUT_OF_RANGE, "/0/properties/0/default" =>
            with_property(
                &json!({ "kind": "integer" }),
                &json!({ "default": "9223372036854775808" }),
            );
        codes::DEFAULT_VIOLATES_CONSTRAINT, "/0/properties/0/default" =>
            with_property(
                &json!({ "kind": "ref", "name": "inventory.reorder_quantity" }),
                &json!({ "default": "0" }),
            );
        codes::DEFAULT_UNCHECKED, "/0/properties/0/default" =>
            with_property(
                &json!({ "kind": "ref", "name": "commerce.price_currency" }),
                &json!({ "default": "EGP" }),
            );
        codes::COMPUTED_WITH_DEFAULT, "/0/properties/0/default" =>
            with_property(
                &json!({ "kind": "integer" }),
                &json!({ "computed": "1 + 1", "default": "2" }),
            );
        codes::EMPTY_COMPUTED, "/0/properties/0/computed" =>
            with_property(
                &json!({ "kind": "integer" }),
                &json!({ "computed": "  " }),
            );
        codes::INVALID_COMPUTED, "/0/properties/0/computed" =>
            with_property(
                &json!({ "kind": "integer" }),
                &json!({ "computed": "self.quantity *" }),
            );
        // Inline types and property constraints reuse the property-type codes.
        property_codes::UNKNOWN_REF, "/0/properties/0/type/name" =>
            with_property(
                &json!({ "kind": "ref", "name": "commerce.missing" }),
                &json!({}),
            );
        property_codes::SCALE_OUT_OF_RANGE, "/0/properties/0/type/scale" =>
            with_property(
                &json!({ "kind": "decimal", "scale": 29 }),
                &json!({}),
            );
        property_codes::CONSTRAINT_NOT_APPLICABLE, "/0/properties/0/constraints/pattern" =>
            with_property(
                &json!({ "kind": "ref", "name": "inventory.net_weight" }),
                &json!({ "constraints": { "pattern": "^x$" } }),
            );
    };
    // Exercise the real model validator before including its observed code in
    // coverage. This catalog exceeds the 4,096 registered-type profile and
    // contains a self-cycle with descendants; no ancestry pass may follow it.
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

fn default_findings(property_type: &serde_json::Value, default: &serde_json::Value) -> Vec<String> {
    findings(&with_property(
        property_type,
        &serde_json::json!({ "default": default }),
    ))
    .into_iter()
    .map(|(code, _)| code)
    .collect()
}

#[test]
fn defaults_follow_the_type_and_constraints_of_the_resolved_property() {
    use serde_json::json;

    let ok = None;
    let mismatch = Some(codes::DEFAULT_TYPE_MISMATCH);
    let out_of_range = Some(codes::DEFAULT_OUT_OF_RANGE);
    let violates = Some(codes::DEFAULT_VIOLATES_CONSTRAINT);
    let unchecked = Some(codes::DEFAULT_UNCHECKED);
    let decimal = json!({ "kind": "decimal", "scale": 2 });
    let decimal_integer = json!({ "kind": "decimal", "scale": 0 });
    let integer = json!({ "kind": "integer" });
    let weight = json!({ "kind": "ref", "name": "inventory.net_weight" });
    let sku = json!({ "kind": "ref", "name": "commerce.sku_code" });
    let uuid = json!({ "kind": "text", "format": "uuid" });
    let utc = json!({ "kind": "timestamp", "timezone": "utc" });
    let offset = json!({ "kind": "timestamp", "timezone": "offset" });
    let status = json!({ "kind": "ref", "name": "commerce.order_status" });
    for (property_type, default, expected) in [
        // Exact decimals: strings only, at most `scale` fraction digits,
        // trailing zeros count, exponents and JSON numbers rejected.
        (&decimal, json!("12.50"), ok),
        (&decimal, json!("-0.01"), ok),
        (&decimal, json!("12.500"), mismatch),
        (&decimal, json!("1e2"), mismatch),
        (&decimal, json!(12), mismatch),
        (&decimal_integer, json!("79228162514264337593543950335"), ok),
        (
            &decimal_integer,
            json!("79228162514264337593543950336"),
            out_of_range,
        ),
        // Integers: no fraction, i64 range.
        (&integer, json!("-9223372036854775808"), ok),
        (&integer, json!("1.0"), mismatch),
        // Bounds of the property and of every definition on its ref chain.
        (&weight, json!("25000.000"), ok),
        (&weight, json!("25000.001"), violates),
        (&weight, json!("-1"), violates),
        // Text: length, pattern (via the ref chain), formats.
        (&sku, json!("AB-12"), ok),
        (&sku, json!("ab-12"), violates),
        (&sku, json!("AB"), violates),
        (&uuid, json!("0190f1c4-7d1e-7c3a-9b5e-3f2a1d4c5b6e"), ok),
        (&uuid, json!("not-a-uuid"), mismatch),
        (
            &json!({ "kind": "text", "format": "email" }),
            json!("ops@example.com"),
            unchecked,
        ),
        (&json!({ "kind": "text" }), json!(5), mismatch),
        // Booleans.
        (&json!({ "kind": "boolean" }), json!("true"), mismatch),
        // Both timestamp policies accept explicit `Z` or numeric offsets;
        // the runtime stores their canonical UTC instant.
        (&utc, json!("2026-03-01T12:00:00Z"), ok),
        (&utc, json!("2026-03-01T14:00:00+02:00"), ok),
        (&utc, json!("2026-03-01T12:00:00"), mismatch),
        (&offset, json!("2026-03-01T14:00:00+02:00"), ok),
        (&offset, json!("2026-03-01T12:00:00Z"), ok),
        (&offset, json!("2026-03-01T14:00:00-00:00"), mismatch),
        (&offset, json!("2026-02-30T00:00:00Z"), mismatch),
        // Dates.
        (&json!({ "kind": "date" }), json!("2028-02-29"), ok),
        (&json!({ "kind": "date" }), json!("2026-02-29"), mismatch),
        // Enums (through a ref).
        (&status, json!("placed"), ok),
        (&status, json!("shipped"), mismatch),
        // Opaque JSON.
        (&json!({ "kind": "json-ext" }), json!({ "a": [1, "b"] }), ok),
        // Not checkable here: fail closed.
        (&json!({ "kind": "duration" }), json!("PT1H"), unchecked),
    ] {
        let codes: Vec<_> = expected.into_iter().collect();
        assert_eq!(
            default_findings(property_type, &default),
            codes,
            "{property_type} default {default}"
        );
    }
}

#[test]
fn keys_admit_registry_and_utc_components_but_not_offset_timestamps() {
    let valid = thing(
        &serde_json::json!([
            { "id": "currency", "type": { "kind": "ref", "name": "commerce.price_currency" } },
            { "id": "at", "type": { "kind": "timestamp", "timezone": "utc" } },
            { "id": "day", "type": { "kind": "date" } },
            { "id": "open", "type": { "kind": "boolean" } }
        ]),
        &serde_json::json!([{ "name": "primary", "properties": ["currency", "at", "day", "open"] }]),
    );
    assert_eq!(findings(&valid), Vec::new());

    let invalid = thing(
        &serde_json::json!([
            { "id": "at", "type": { "kind": "timestamp", "timezone": "offset" } },
            // Nullability through the ref chain.
            { "id": "expires", "type": { "kind": "ref", "name": "commerce.expiry_date" } }
        ]),
        &serde_json::json!([{ "name": "primary", "properties": ["at", "expires"] }]),
    );
    assert_eq!(
        findings(&invalid),
        vec![
            (
                codes::INADMISSIBLE_KEY_KIND.to_owned(),
                "/0/identity/0/properties/0".to_owned()
            ),
            (
                codes::NULLABLE_KEY_COMPONENT.to_owned(),
                "/0/identity/0/properties/1".to_owned()
            ),
        ]
    );
}

#[test]
fn naming_series_contracts_validate_patterns_scopes_timezone_and_reset_periods() {
    let valid = naming_series_thing(serde_json::json!({
        "pattern": "PO-{company}-{YYYY}{MM}{DD}-{#####}",
        "timezone": "America/New_York",
        "scopeFields": ["company"],
        "resetPolicy": "day",
        "gapPolicy": "gapless_within_commit"
    }));
    assert_eq!(findings(&valid), Vec::new());

    let invalid_scope_boundary = serde_json::json!({
        "pattern": "PO-{company}_{#####}",
        "timezone": "UTC",
        "scopeFields": ["company"],
        "resetPolicy": "never",
        "gapPolicy": "allow_gaps"
    });
    let mut missing_reset_token = invalid_scope_boundary.clone();
    missing_reset_token["pattern"] = serde_json::json!("PO-{company}-{MM}-{#####}");
    missing_reset_token["resetPolicy"] = serde_json::json!("month");
    let mut missing_scope_token = invalid_scope_boundary.clone();
    missing_scope_token["pattern"] = serde_json::json!("PO-{YYYY}-{#####}");

    for invalid in [
        naming_series_thing(invalid_scope_boundary),
        naming_series_thing(missing_reset_token),
        naming_series_thing(missing_scope_token),
    ] {
        assert!(
            findings(&invalid)
                .iter()
                .any(|(code, _)| code == codes::INVALID_NAMING_SERIES),
            "invalid naming-series contract must be rejected"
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

/// `naming_series_thing` with constraints on `number` and `company` (null: none).
fn constrained(
    series: serde_json::Value,
    number: serde_json::Value,
    company: serde_json::Value,
) -> serde_json::Value {
    let mut value = naming_series_thing(series);
    for (index, constraints) in [(0_usize, number), (1, company)] {
        if !constraints.is_null() {
            value[0]["properties"][index]["constraints"] = constraints;
        }
    }
    value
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

/// A plain-text property with these constraints.
fn text_property(id: &str, constraints: serde_json::Value) -> serde_json::Value {
    let mut property = serde_json::json!({ "id": id, "type": { "kind": "text" } });
    property["constraints"] = constraints;
    property
}

#[test]
fn naming_series_checks_the_same_bounds_at_the_declaration_and_inherited_scope() {
    use crate::ir_fixture as ir;
    use serde_json::{Value, json};

    const PATTERN: &str = "/0/identity/0/namingSeries/pattern";
    const SCOPE: &str = "/0/identity/0/namingSeries/scopeFields/0";
    const EXTENDS: &str = "/1/extends";
    let check = |model: &Value, expected: Option<&str>| {
        let found = findings(model);
        if let Some(at) = expected {
            assert!(
                found.contains(&(codes::INVALID_NAMING_SERIES.to_owned(), at.to_owned())),
                "{model}: {found:?}"
            );
        } else {
            assert_eq!(found, [], "{model}");
        }
    };
    let yearly = series("PO-{YYYY}-{#####}", false, "year", "allow_gaps");
    let scoped = series("{company}-{#}", true, "never", "allow_gaps");
    let invoice = series("INV-{#####}", false, "never", "allow_gaps");
    let bound_cases = [
        (
            &yearly,
            false,
            json!({"maxLength":12}),
            Value::Null,
            Some(PATTERN),
        ),
        (
            &yearly,
            false,
            json!({"minLength":14}),
            Value::Null,
            Some(PATTERN),
        ),
        (
            &yearly,
            false,
            json!({"minLength":13,"maxLength":13}),
            Value::Null,
            None,
        ),
        (
            &scoped,
            true,
            json!({"maxLength":10}),
            json!({"minLength":20}),
            Some(PATTERN),
        ),
        (
            &scoped,
            true,
            json!({"maxLength":4}),
            json!({"minLength":2}),
            None,
        ),
        (
            &scoped,
            true,
            json!({"minLength":5}),
            json!({"maxLength":2}),
            Some(PATTERN),
        ),
        (
            &scoped,
            true,
            json!({"minLength":4}),
            json!({"maxLength":2}),
            None,
        ),
        (
            &scoped,
            true,
            Value::Null,
            json!({"maxLength":0,"pattern":"^X$"}),
            Some(SCOPE),
        ),
        (
            &scoped,
            true,
            Value::Null,
            json!({"minLength":MAX_OBJECT_KEY_BYTES - 2}),
            None,
        ),
        (
            &scoped,
            true,
            Value::Null,
            json!({"minLength":MAX_OBJECT_KEY_BYTES}),
            Some(PATTERN),
        ),
        (
            &scoped,
            true,
            json!({"minLength":MAX_OBJECT_KEY_BYTES}),
            Value::Null,
            None,
        ),
        (
            &scoped,
            true,
            json!({"minLength":MAX_OBJECT_KEY_BYTES + 1}),
            Value::Null,
            Some(PATTERN),
        ),
        (
            &invoice,
            false,
            json!({"pattern":"^X$"}),
            Value::Null,
            Some(PATTERN),
        ),
    ];
    for (series, scoped, number, company, expected) in bound_cases {
        check(
            &constrained(series.clone(), number.clone(), company.clone()),
            expected,
        );
        let child: Vec<_> = [("number", number), ("company", company)]
            .into_iter()
            .filter(|(_, constraints)| !constraints.is_null())
            .map(|(id, constraints)| text_property(id, constraints))
            .collect();
        check(
            &inherited_series(series.clone(), scoped, json!(child)),
            expected.map(|_| EXTENDS),
        );
    }

    for (extra, expected) in [(0, None), (1, Some(PATTERN))] {
        let prefix = "x".repeat(MAX_OBJECT_KEY_BYTES - 12 + extra);
        let pattern = format!("{prefix}{{YYYY}}-{{company}}-{{#####}}");
        check(
            &naming_series_thing(series(&pattern, true, "year", "allow_gaps")),
            expected,
        );
    }
    let unicode = "é".repeat((MAX_OBJECT_KEY_BYTES - 10) / 2);
    let pattern = format!("{unicode}{{YYYY}}-{{#####}}");
    check(
        &constrained(
            series(&pattern, false, "year", "allow_gaps"),
            json!({"maxLength":2053}),
            Value::Null,
        ),
        None,
    );

    let mut shared = naming_series_thing(series("inv-{#####}", false, "never", "allow_gaps"));
    shared[0]["properties"] =
        json!([{"id":"number","type":{"kind":"ref","name":"commerce.sku_code"}}]);
    check(&shared, Some(PATTERN));

    let gapless = "gapless_within_commit";
    for (property, pattern, scoped) in [
        ("number", "PO-{YYYY}-{#####}", false),
        ("company", "PO-{company}-{YYYY}-{#####}", true),
    ] {
        check(
            &inherited_series(
                series(pattern, scoped, "year", gapless),
                scoped,
                json!([{"id": property, "type": {"kind":"text","format":"uuid"}}]),
            ),
            Some(EXTENDS),
        );
    }
    let mut duplicate = inherited_series(
        series("BASE-{YYYY}-{#####}", false, "year", gapless),
        false,
        json!([ir::primitive_property("child_number", "text")]),
    );
    duplicate[0]["properties"][0]["id"] = json!("base_number");
    duplicate[0]["identity"][0]["properties"] = json!(["base_number"]);
    duplicate[1]["identity"] = json!([{
        "name":"child_number_key","properties":["child_number"],
        "namingSeries":series("CHILD-{YYYY}-{#####}", false, "year", gapless)
    }]);
    check(&duplicate, Some("/1/identity/0/namingSeries"));
}

#[test]
fn keys_with_the_same_components_but_different_rules_are_distinct() {
    let text = serde_json::json!({ "kind": "text" });
    let value = thing(
        &serde_json::json!([{ "id": "email", "type": text }, { "id": "region", "type": text }]),
        &serde_json::json!([
            { "name": "raw", "properties": ["email", "region"] },
            { "name": "folded", "properties": ["region", "email"],
              "rule": { "normalize": [{ "property": "email", "steps": ["lowercase"] }] } },
            { "name": "trimmed_folded", "properties": ["email", "region"],
              "rule": { "normalize": [{ "property": "email", "steps": ["trim", "lowercase"] }] } },
            // Step order is significant.
            { "name": "folded_trimmed", "properties": ["email", "region"],
              "rule": { "normalize": [{ "property": "email", "steps": ["lowercase", "trim"] }] } },
            { "name": "matched", "properties": ["email", "region"],
              "rule": { "matchPolicy": "crm.party_email_exact" } }
        ]),
    );
    assert_eq!(findings(&value), Vec::new());

    // Identical effective rules, permuted components: redundant.
    let redundant = thing(
        &serde_json::json!([{ "id": "email", "type": text }, { "id": "region", "type": text }]),
        &serde_json::json!([
            { "name": "folded", "properties": ["email", "region"],
              "rule": { "normalize": [{ "property": "email", "steps": ["lowercase"] }],
                        "matchPolicy": "crm.party_email_exact" } },
            { "name": "folded_again", "properties": ["region", "email"],
              "rule": { "matchPolicy": "crm.party_email_exact",
                        "normalize": [{ "property": "email", "steps": ["lowercase"] }] } }
        ]),
    );
    assert_eq!(
        findings(&redundant),
        vec![(
            codes::REDUNDANT_KEY.to_owned(),
            "/0/identity/1/properties".to_owned()
        )]
    );
}

#[test]
fn key_order_is_significant_but_not_for_redundancy() {
    // Distinct component sets are distinct keys, overlapping is fine.
    let value = thing(
        &serde_json::json!([
            { "id": "a", "type": { "kind": "text" } },
            { "id": "b", "type": { "kind": "text" } }
        ]),
        &serde_json::json!([
            { "name": "primary", "properties": ["a", "b"] },
            { "name": "by_a", "properties": ["a"] }
        ]),
    );
    assert_eq!(findings(&value), Vec::new());
}
