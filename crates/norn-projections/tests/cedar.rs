#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use norn_ir::{ActionRoot, ObjectTypeDef, PropertyTypeDef};
use norn_projections::{
    CedarAttribute as CA, CedarLoss, CedarPrincipalAttribute as CPA, project_cedar_schema,
    project_cedar_schema_with_catalog, project_cedar_schema_with_catalog_and_principal_attributes,
};
use serde_json::json;

const MINIMAL_GOLDEN: &str = "projections/cedar/minimal.cedarschema";
const REPRESENTATIVE_ATTRIBUTES_GOLDEN: &str = "projections/cedar/representative.attributes.txt";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}
fn object_type(value: serde_json::Value) -> ObjectTypeDef {
    serde_json::from_value(value).expect("object type decodes")
}
fn property_type(value: serde_json::Value) -> PropertyTypeDef {
    serde_json::from_value(value).expect("property type decodes")
}
fn action(value: serde_json::Value) -> ActionRoot {
    serde_json::from_value(value).expect("action decodes")
}

fn attributes_text(attributes: &BTreeMap<String, BTreeMap<String, CA>>) -> String {
    let mut lines = Vec::new();
    for (entity_type, projected) in attributes {
        for (name, attribute) in projected {
            let value = match attribute {
                CA::Bool => "Bool".to_owned(),
                CA::Long => "Long".to_owned(),
                CA::String => "String".to_owned(),
                CA::Decimal => "Decimal".to_owned(),
                CA::Link { many } => format!("Link {{ many: {many} }}"),
            };
            lines.push(format!("{entity_type}.{name} = {value}"));
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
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
fn minimal_schema_matches_its_golden() {
    let projection = project_cedar_schema(&[object_type(json!({"name": "demo.Note"}))], &[], &[]);
    let golden = std::fs::read_to_string(fixtures().join(MINIMAL_GOLDEN))
        .expect("minimal Cedar golden exists");
    assert_eq!(projection.schema, golden);
    assert_eq!(projection.losses, []);
    assert_eq!(projection.attributes["demo.Note"].len(), 0);
    assert!(!projection.attributes.contains_key("Norn::Actor"));
}

#[test]
fn principal_attribute_projection_emits_only_safe_typed_actor_fields() {
    let object_types = vec![object_type(json!({"name": "demo.Note"}))];
    let attributes = BTreeMap::from([
        ("business_unit".into(), CPA::String),
        ("business_units".into(), CPA::StringSet),
        ("enabled".into(), CPA::Bool),
        ("counts".into(), CPA::LongSet),
    ]);
    let p = project_cedar_schema_with_catalog_and_principal_attributes(
        &object_types,
        &[],
        &[],
        &[],
        &attributes,
    );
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
    let p2 = project_cedar_schema_with_catalog_and_principal_attributes(
        &object_types,
        &[],
        &[],
        &[],
        &invalid,
    );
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
    assert_eq!(
        attributes_text(&p.attributes),
        std::fs::read_to_string(fixtures().join(REPRESENTATIVE_ATTRIBUTES_GOLDEN)).expect("golden")
    );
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
fn unsupported_semantics_and_reserved_names_are_reported() {
    let (types, catalog, actions) = representative_model();
    let p = project_cedar_schema_with_catalog(&types, &[], &catalog, &actions);
    let has = |s: &str, r: &str| {
        p.losses
            .iter()
            .any(|l| l.subject == s && l.reason.contains(r))
    };
    for (s, r) in [
        ("alpha.Root.payload", "opaque JSON"),
        ("alpha.Root.total", "decimal scale and numeric comparison"),
        ("alpha.Root.code", "text format constraint"),
        ("alpha.Root.code", "text length or pattern"),
        ("alpha.Root.scope", "reserved Cedar scope"),
        ("alpha.Root.acted_by", "reserved Cedar scope"),
        ("alpha.Target.scope", "reserved Cedar scope"),
        ("alpha.Root.parent", "hierarchy marker"),
        ("alpha.Root.parent.rank", "link property"),
        ("alpha.update", "context values are not typed"),
        ("alpha.update", "scope dimensions"),
    ] {
        assert!(has(s, r), "{s}: {r}");
    }
    assert!(!has("alpha.Root.thing", "minimum cardinality"));
    assert!(p.losses.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(
        p.losses
            .iter()
            .cloned()
            .collect::<BTreeSet<CedarLoss>>()
            .len(),
        p.losses.len()
    );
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
fn the_empty_catalog_wrapper_reports_refs_instead_of_guessing_their_type() {
    let objs = vec![object_type(
        json!({"name": "demo.Referenced", "properties": [{"id": "code", "type": {"kind": "ref", "name": "shared.code"}}]}),
    )];
    let p = project_cedar_schema(&objs, &[], &[]);
    assert!(!p.schema.contains("code?:"));
    assert!(
        p.losses
            .iter()
            .any(|l| l.subject == "demo.Referenced.code -> shared.code"
                && l.reason.contains("absent from the supplied catalog"))
    );
}

#[test]
fn parent_interface_inverse_attributes_reach_child_interface_implementers() {
    let objs: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {"name":"demo.Source","links":[{"id":"owner","target":"demo.Parent","inverse":"sources","cardinality":{"to":"one","from":"many"}}]},
        {"name":"demo.Target","implements":["demo.Child"]}
    ])).expect("objects");
    let ifaces: Vec<norn_ir::InterfaceDef> = serde_json::from_value(
        json!([{"name":"demo.Parent"},{"name":"demo.Child","extends":["demo.Parent"]}]),
    )
    .expect("interfaces");
    let p = project_cedar_schema(&objs, &ifaces, &[]);
    assert_eq!(
        p.losses,
        vec![
            CedarLoss {
                subject: "demo.Source.owner".into(),
                reason: "EntityIR has no hierarchy marker, so Cedar memberOf cannot be inferred"
            },
            CedarLoss {
                subject: "demo.Source.owner".into(),
                reason: "link target type is not constrained by the generic Cedar record"
            },
            CedarLoss {
                subject: "demo.Target".into(),
                reason: "implemented interface identity is not represented in Cedar"
            },
            CedarLoss {
                subject: "demo.Target.sources".into(),
                reason: "inverse link target type is not constrained by the generic Cedar record"
            },
        ]
    );
    assert!(p.schema.contains("sources?: Set<"));
}

#[test]
fn synchronous_writer_authorization_projects_exact_declared_resource_types() {
    let (types, properties, actions) = representative_model();
    let names = [
        "alpha.Root",
        "alpha.Child",
        "alpha.Target",
        "alpha.SpecialTarget",
    ];
    for synchronous in [false, true] {
        for mask in 0_u8..16 {
            let mut src = serde_json::to_value(&actions[0]).expect("action");
            src["effectProgram"] = json!({"kind":"fire_transition","objectIdField":"id","objectKind":"alpha.Root","entityArtifactId":"alpha.Root","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"approve"});
            src["writes"] = json!(
                names
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| mask & (1_u8 << i) != 0)
                    .map(|(_, n)| json!({"entityKind":n,"change":"modified"}))
                    .collect::<Vec<_>>()
            );
            if synchronous {
                src["synchronousRule"] =
                    json!({"artifactId":"alpha.writer.rule","version":"1.0.0"});
            }
            let p = project_cedar_schema_with_catalog(&types, &[], &properties, &[action(src)]);
            let mut exp = vec!["alpha::Child", "alpha::Root"];
            if synchronous && mask & 0b1100 != 0 {
                exp.push("alpha::SpecialTarget");
            }
            if synchronous && mask & 0b0100 != 0 {
                exp.push("alpha::Target");
            }
            assert!(
                p.schema
                    .contains(&format!("resource: [{}]", exp.join(", "))),
                "mask={mask}, sync={synchronous}: {}",
                p.schema
            );
            assert!(
                !p.resource_actions
                    .contains_key(&norn_ir::ObjectTypeName("alpha.Target".into()))
            );
            assert!(
                !p.resource_actions
                    .contains_key(&norn_ir::ObjectTypeName("alpha.SpecialTarget".into()))
            );
        }
    }
}

#[test]
fn create_only_writer_projects_declared_resource_types() {
    let (types, properties, actions) = representative_model();
    for (write_mode, projects) in [
        (json!({"kind":"create_only"}), true),
        (json!({"kind":"upsert"}), false),
    ] {
        let mut src = serde_json::to_value(&actions[0]).expect("action");
        src["effectProgram"] = json!({"kind":"upsert_input_object","objectIdField":"id","objectKind":"alpha.Root","entityArtifactId":"alpha.Root","entityArtifactVersion":"1.0.0","writeMode":write_mode});
        src["writes"] = json!([{"entityKind":"alpha.Root","change":"created"},{"entityKind":"alpha.Target","change":"created"}]);
        src["synchronousRule"] = json!({"artifactId":"alpha.writer.rule","version":"1.0.0"});
        let p = project_cedar_schema_with_catalog(&types, &[], &properties, &[action(src)]);
        let exp = if projects {
            "alpha::Child, alpha::Root, alpha::SpecialTarget, alpha::Target"
        } else {
            "alpha::Child, alpha::Root"
        };
        assert!(
            p.schema.contains(&format!("resource: [{exp}]")),
            "{write_mode}: {}",
            p.schema
        );
    }
}

#[test]
fn refusal_detail_pdp_fixture_matches_the_generated_host_schema() {
    let entities = project_cedar_schema(&[], &[], &[]);
    let host = norn_projections::project_host_access_schema(&[]);
    assert_eq!(
        format!("{}\n{}", entities.schema, host),
        include_str!("../../norn-api/tests/fixtures/refusal-access.cedarschema")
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
