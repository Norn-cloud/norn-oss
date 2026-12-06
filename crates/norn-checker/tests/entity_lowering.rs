#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! `EntityIR` v1 → v2 lowering coverage and goldens.
use crate::core_preservation_fixtures::{read_json, repo_root};
use crate::ir_fixture as ir;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use norn_checker::entity_lowering::{
    ENTITY_V1_DEPRECATED, json_ext_primitive_type, lower_field_type_v1,
};
use norn_checker::{
    EffectiveObjectType, EntityForm, check_artifact_json, codes, decode_artifact_json,
    entity_object_type, entity_v1_deprecation, lower_entity_v1, relation_link,
};
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, DiagnosticSeverity, EntityFieldV1, EntityRootV1,
    PropertyType,
};
use serde_json::{Value, json};

const UPDATE_ENV: &str = "NORN_CHECKER_UPDATE_GOLDENS";

fn json_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("fixture directory should be readable") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            json_files(&path, files);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            files.push(path);
        }
    }
}

fn envelope(path: &Path, value: &Value) -> ArtifactEnvelope {
    assert_eq!(
        check_artifact_json(value),
        Vec::new(),
        "{} is not a valid fixture",
        path.display()
    );
    decode_artifact_json(value)
        .unwrap_or_else(|diagnostics| panic!("{}: {diagnostics:?}", path.display()))
}

fn lowerings(dir: &Path) -> Vec<(String, Value)> {
    let mut files = Vec::new();
    json_files(&repo_root().join("fixtures/ir"), &mut files);
    files.sort();
    files
        .into_iter()
        .filter(|path| !path.starts_with(dir))
        .filter_map(|path| {
            let value = read_json(&path);
            let kind = value.get("kind")?.as_str()?;
            let payload = value.get("payload")?;
            if kind != "relation" && (kind != "entity" || payload.get("entityVersion").is_some()) {
                return None;
            }
            let artifact = envelope(&path, &value);
            let lowered = if kind == "entity" {
                let ArtifactPayload::Entity(payload) = &artifact.payload else {
                    panic!("{} is not an entity", path.display());
                };
                let entity = entity_object_type(payload)
                    .expect("v1 entity lowers")
                    .expect("object type");
                assert_eq!(entity.form, EntityForm::V1, "{}", path.display());
                serde_json::to_value(&entity.root).expect("lowered root serializes")
            } else {
                let ArtifactPayload::Relation(payload) = &artifact.payload else {
                    panic!("{} is not a relation", path.display());
                };
                let relation = relation_link(&artifact.name, payload).expect("relation lowers");
                json!({ "source": relation.source, "link": relation.link })
            };
            Some((
                path.file_name()
                    .expect("fixture name")
                    .to_string_lossy()
                    .into_owned(),
                lowered,
            ))
        })
        .collect()
}

#[test]
fn every_v1_entity_and_relation_fixture_has_a_current_lowering_golden() {
    let dir = repo_root().join("fixtures/ir/entity-v2/lowered");
    let lowerings = lowerings(&dir);
    let names: BTreeSet<_> = lowerings.iter().map(|(name, _)| name.clone()).collect();
    for required in [
        "retail-sku.entity.json",
        "retail-sku-supplier.relation.json",
    ] {
        assert!(
            names.contains(required),
            "fixture {required} was not discovered"
        );
    }
    let update = std::env::var_os(UPDATE_ENV).is_some();
    if update {
        fs::create_dir_all(&dir).expect("lowered golden directory should be creatable");
    }
    for (name, lowered) in &lowerings {
        let path = dir.join(name);
        if update {
            let mut rendered =
                serde_json::to_string_pretty(lowered).expect("golden should serialize");
            rendered.push('\n');
            fs::write(&path, rendered).expect("golden should be writable");
            continue;
        }
        assert!(
            path.exists() && read_json(&path) == *lowered,
            "{} is missing or stale; regenerate with `{UPDATE_ENV}=1 cargo test -p norn-checker --test suites entity_lowering::`",
            path.display()
        );
    }

    let on_disk: BTreeSet<String> = fs::read_dir(&dir)
        .expect("lowered golden directory should be readable")
        .map(|entry| {
            entry
                .expect("directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        on_disk, names,
        "fixtures/ir/entity-v2/lowered has stale goldens"
    );
}

#[test]
fn v1_type_and_field_markings_survive_lowering_and_accumulate_effectively() {
    let v1: EntityRootV1 = serde_json::from_value(json!({
        "objectKind": "demo.Person",
        "markings": ["pii.contact"],
        "fields": {
            "email": { "type": "text", "required": true, "markings": ["pii.identity"] },
            "name": { "type": "text", "required": true }
        }
    }))
    .expect("marked V1 entity decodes");
    let lowered = lower_entity_v1(&v1);
    let contact = norn_ir::MarkingId("pii.contact".into());
    let identity = norn_ir::MarkingId("pii.identity".into());
    assert_eq!(lowered.object_type.markings, std::slice::from_ref(&contact));
    assert_eq!(
        lowered.object_type.properties[0].markings,
        std::slice::from_ref(&identity)
    );
    let effective = EffectiveObjectType::standalone(&lowered.object_type).expect("standalone type");
    assert_eq!(
        effective.property("email").expect("email").markings,
        [contact.clone(), identity]
    );
    assert_eq!(
        effective.property("name").expect("name").markings,
        [contact]
    );
}

#[test]
fn every_v1_field_type_and_requiredness_lowers() {
    let v1: EntityRootV1 = serde_json::from_value(json!({
        "objectKind": "demo.Everything",
        "fields": {
            "a_text": { "type": "text", "required": true },
            "b_string": { "type": "string" },
            "c_integer": { "type": "integer", "required": false },
            "d_number": { "type": "number", "required": true },
            "e_boolean": { "type": "boolean" },
            "f_object": { "type": "object" },
            "g_array": { "type": "array", "required": true },
            "h_enum": { "type": "enum", "values": ["open", "closed"] }
        },
        "mutationAuthority": { "kind": "domain_engine", "domain": "inventory" },
        "overlaySources": ["demo.overlay"],
        "extensions": { "demo/1.0.0": { "note": true } }
    }))
    .expect("v1 root decodes");
    assert_eq!(
        serde_json::to_value(lower_entity_v1(&v1)).expect("serializes"),
        json!({
            "entityVersion": "2.0",
            "objectType": ir::object_type("demo.Everything", json!([
                    ir::primitive_property("a_text", "text"),
                    { "id": "b_string", "type": { "kind": "text" }, "constraints": { "nullable": true } },
                    { "id": "c_integer", "type": { "kind": "integer" }, "constraints": { "nullable": true } },
                    { "id": "d_number", "type": { "kind": "json-ext", "schema": { "type": "number" } } },
                    { "id": "e_boolean", "type": { "kind": "boolean" }, "constraints": { "nullable": true } },
                    { "id": "f_object", "type": { "kind": "json-ext", "schema": { "type": "object" } }, "constraints": { "nullable": true } },
                    { "id": "g_array", "type": { "kind": "json-ext", "schema": { "type": "array" } } },
                    {
                        "id": "h_enum",
                        "type": ir::enum_type(&["open", "closed"]),
                        "constraints": { "nullable": true }
                    }
                ])),
            "mutationAuthority": { "kind": "domain_engine", "domain": "inventory" },
            "extensions": { "demo/1.0.0": { "note": true } }
        })
    );
}

#[test]
fn only_lowered_json_types_read_back_as_json_ext_primitives() {
    for (kind, expected) in [
        ("number", Some("number")),
        ("object", Some("object")),
        ("array", Some("array")),
        ("text", None),
        ("integer", None),
    ] {
        let field: EntityFieldV1 =
            serde_json::from_value(json!({"type": kind, "required": true})).expect("v1 field");
        assert_eq!(
            json_ext_primitive_type(&lower_field_type_v1(&field)),
            expected,
            "{kind}"
        );
    }
    assert_eq!(
        json_ext_primitive_type(&PropertyType::JsonExt { schema: None }),
        None
    );
    let wider: PropertyType = serde_json::from_value(json!({
        "kind": "json-ext",
        "schema": { "type": "number", "minimum": 0 }
    }))
    .expect("json-ext decodes");
    assert_eq!(json_ext_primitive_type(&wider), None);
}

#[test]
fn v2_definition_forms_without_an_object_type_read_as_none() {
    let path = repo_root().join("fixtures/ir/entity-v2/artifact-set/party.interface.entity.json");
    let artifact = envelope(&path, &read_json(&path));
    let ArtifactPayload::Entity(payload) = &artifact.payload else {
        panic!("entity fixture");
    };
    assert_eq!(entity_object_type(payload), Ok(None));
}

#[test]
fn deprecation_is_a_registered_warning_on_v1_entities_only() {
    let entry = codes::lookup(ENTITY_V1_DEPRECATED).expect("registered");
    assert_eq!(entry.severity, DiagnosticSeverity::Warning);

    let v1_path = repo_root().join("fixtures/ir/retail-sku.entity.json");
    let v1 = envelope(&v1_path, &read_json(&v1_path));
    let warning = entity_v1_deprecation(&v1).expect("v1 entity is deprecated");
    assert_eq!(warning.code, ENTITY_V1_DEPRECATED);
    assert_eq!(warning.severity, DiagnosticSeverity::Warning);
    assert_eq!(warning.artifact_id.as_deref(), Some("retail.Sku.entity"));

    for other in [
        "fixtures/ir/retail-sku-v2.entity.json",
        "fixtures/ir/retail-sku-supplier.relation.json",
    ] {
        let path = repo_root().join(other);
        assert_eq!(
            entity_v1_deprecation(&envelope(&path, &read_json(&path))),
            None,
            "{other}"
        );
    }
}
