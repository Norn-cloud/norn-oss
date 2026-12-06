#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use std::collections::BTreeMap;

use norn_ir::{ActionRoot, ObjectTypeDef, PropertyTypeDef};
use norn_projections::{
    CedarAttribute as CA, CedarPrincipalAttribute as CPA, project_cedar_schema_with_catalog,
    project_cedar_schema_with_catalog_and_principal_attributes,
};
use serde_json::json;

fn object_type(value: serde_json::Value) -> ObjectTypeDef {
    serde_json::from_value(value).expect("object type decodes")
}
fn property_type(value: serde_json::Value) -> PropertyTypeDef {
    serde_json::from_value(value).expect("property type decodes")
}
fn action(value: serde_json::Value) -> ActionRoot {
    serde_json::from_value(value).expect("action decodes")
}

fn representative_model() -> (Vec<ObjectTypeDef>, Vec<PropertyTypeDef>, Vec<ActionRoot>) {
    let types = vec![
        object_type(
            json!({"name": "alpha.Root", "properties": [{"id": "code", "type": {"kind": "ref", "name": "shared.code"}}, {"id": "enabled", "type": {"kind": "boolean"}}, {"id": "count", "type": {"kind": "integer"}}, {"id": "total", "type": {"kind": "decimal", "scale": 2}}, {"id": "payload", "type": {"kind": "json-ext"}}, {"id": "scope", "type": {"kind": "text"}}, {"id": "acted_by", "type": {"kind": "text"}}], "links": [{"id": "parent", "target": "alpha.Target", "cardinality": {"to": "one", "from": "many"}, "inverse": "children", "properties": [{"id": "rank", "type": {"kind": "integer"}}]}, {"id": "thing", "target": "alpha.NamedThing", "cardinality": {"to": "many", "from": "one"}, "inverse": "things"}]}),
        ),
        object_type(
            json!({"name": "alpha.Child", "extends": "alpha.Root", "properties": [{"id": "code", "type": {"kind": "enum", "values": [{"value": "A"}]}}]}),
        ),
        object_type(
            json!({"name": "alpha.Target", "implements": ["alpha.NamedThing"], "properties": [{"id": "scope", "type": {"kind": "text"}}]}),
        ),
        object_type(json!({"name": "alpha.SpecialTarget", "extends": "alpha.Target"})),
    ];
    let catalog = vec![
        property_type(
            json!({"name": "shared.code", "type": {"kind": "ref", "name": "shared.code_base"}}),
        ),
        property_type(
            json!({"name": "shared.code_base", "type": {"kind": "text", "format": "uuid"}, "constraints": {"maxLength": 32, "pattern": "^[A-Z]+$"}}),
        ),
    ];
    let actions = vec![action(
        json!({"actionId": "alpha.update", "scopeRequired": ["org"], "idempotent": false, "ledgered": false, "inputSchema": {}, "outputSchema": {}, "effectProgram": {"kind": "upsert_input_object", "objectIdField": "id", "objectKind": "alpha.Root", "entityArtifactId": "alpha.Root", "entityArtifactVersion": "1.0.0"}}),
    )];
    (types, catalog, actions)
}

#[test]
fn principal_attribute_projection_emits_only_safe_typed_actor_fields() {
    let objs = vec![object_type(json!({"name": "demo.Note"}))];
    let project = |attrs: &BTreeMap<String, CPA>| {
        project_cedar_schema_with_catalog_and_principal_attributes(&objs, &[], &[], &[], attrs)
    };
    let attributes = BTreeMap::from([
        ("business_unit".into(), CPA::String),
        ("business_units".into(), CPA::StringSet),
        ("enabled".into(), CPA::Bool),
        ("counts".into(), CPA::LongSet),
    ]);
    let p = project(&attributes);
    assert_eq!(p.principal_attributes, attributes);
    for s in [
        "business_unit?: String",
        "business_units?: Set<String>",
        "enabled?: Bool",
        "counts?: Set<Long>",
    ] {
        assert!(p.schema.contains(s), "{s}");
    }
    let invalid: BTreeMap<String, CPA> = [
        "scope",
        "represents",
        "acted_by",
        "bad-name",
        "x }; entity Escape {",
    ]
    .into_iter()
    .map(|k| (k.into(), CPA::String))
    .collect();
    let p2 = project(&invalid);
    assert_eq!(
        (p2.principal_attributes.len(), p2.losses.len()),
        (0, invalid.len())
    );
    assert!(!p2.schema.contains("bad-name") && !p2.schema.contains("entity Escape"));
}

#[test]
fn inheritance_catalog_refs_links_and_actions_project_deterministically() {
    let (types, catalog, actions) = representative_model();
    let p = project_cedar_schema_with_catalog(&types, &[], &catalog, &actions);
    for s in [
        "code?: String",
        "enabled?: Bool",
        "count?: Long",
        "total?: String",
        "parent?: { type: String, key: String }",
        "thing?: Set<{ type: String, key: String }>",
        "children?: Set<{ type: String, key: String }>",
        "things?: { type: String, key: String }",
        "action \"alpha.update\" appliesTo",
        "resource: [alpha::Child, alpha::Root]",
    ] {
        assert!(p.schema.contains(s), "{s}");
    }
    for name in ["alpha.Root", "alpha.Child"] {
        assert_eq!(
            p.resource_actions[&norn_ir::ObjectTypeName(name.into())],
            vec!["alpha.update".to_owned()]
        );
    }
    assert!(
        !p.resource_actions
            .contains_key(&norn_ir::ObjectTypeName("alpha.Target".into()))
    );
    for absent in ["payload?:", "scope?:", "acted_by?: String"] {
        assert!(!p.schema.contains(absent), "{absent}");
    }
    for (ty, attr, exp) in [
        ("alpha.Child", "total", CA::Decimal),
        ("alpha.Root", "parent", CA::Link { many: false }),
        ("alpha.Root", "thing", CA::Link { many: true }),
        ("alpha.SpecialTarget", "children", CA::Link { many: true }),
        ("alpha.SpecialTarget", "things", CA::Link { many: false }),
    ] {
        assert_eq!(p.attributes[ty][attr], exp, "{ty}.{attr}");
    }
    for projected in p.attributes.values() {
        assert!(!projected.contains_key("scope") && !projected.contains_key("acted_by"));
    }
    assert!(!p.attributes.contains_key("Norn::Actor"));
    let (mut rt, mut rc, mut ra) = representative_model();
    rt.reverse();
    rc.reverse();
    ra.reverse();
    assert_eq!(p, project_cedar_schema_with_catalog(&rt, &[], &rc, &ra));
    assert!(p.losses.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn missing_and_cyclic_property_refs_are_losses_and_omit_the_attribute() {
    let objs = vec![object_type(
        json!({"name": "demo.BadRefs", "properties": [{"id": "missing", "type": {"kind": "ref", "name": "shared.missing"}}, {"id": "cycle", "type": {"kind": "ref", "name": "shared.a"}}]}),
    )];
    let cat = vec![
        property_type(json!({"name": "shared.a", "type": {"kind": "ref", "name": "shared.b"}})),
        property_type(json!({"name": "shared.b", "type": {"kind": "ref", "name": "shared.a"}})),
    ];
    let p = project_cedar_schema_with_catalog(&objs, &[], &cat, &[]);
    assert!(!p.schema.contains("missing?:") && !p.schema.contains("cycle?:"));
    assert!(
        p.losses
            .iter()
            .any(|l| l.subject == "demo.BadRefs.missing -> shared.missing"
                && l.reason.contains("absent from the supplied catalog"))
    );
    assert!(
        p.losses
            .iter()
            .any(|l| l.subject == "demo.BadRefs.cycle -> shared.a"
                && l.reason.contains("reference chain is cyclic"))
    );
}

#[test]
fn cedar_rejects_reserved_keywords_host_collisions_and_duplicate_action_resource_actions() {
    let (mut types, properties, actions) = representative_model();
    types.extend([
        object_type(json!({"name": "Norn.Custom", "properties": [{"id": "in", "type": {"kind": "text"}}]})),
        object_type(json!({"name": "norn.Ledger", "properties": [{"id": "note", "type": {"kind": "text"}}]})),
        object_type(json!({"name": "alpha.KeywordTest", "properties": [{"id": "in", "type": {"kind": "text"}}, {"id": "action", "type": {"kind": "text"}}]})),
    ]);
    let p = project_cedar_schema_with_catalog(
        &types,
        &[],
        &properties,
        &[actions[0].clone(), actions[0].clone()],
    );
    assert!(!p.schema.contains("entity Custom") && !p.schema.contains("entity Ledger"));
    assert!(
        !p.attributes["alpha.KeywordTest"].contains_key("in")
            && p.attributes["alpha.KeywordTest"].contains_key("action")
    );
    assert!(p.resource_actions.is_empty());
}
