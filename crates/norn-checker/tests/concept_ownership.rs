use std::collections::BTreeSet;

use norn_checker::entity_artifacts::ConceptOwnership;
use norn_checker::object_types::codes;
use norn_checker::receipt::ArtifactRef;
use norn_checker::{Diagnostic, EntityArtifactSetContext, TenantLayer, check_artifact_set};
use norn_ir::{ArtifactEnvelope, ConceptId, ExtensionNamespace};
use serde_json::{Value, json};

use crate::ir_fixture::{Envelope, dependency, entity, entity_extension, primitive_property};

type Test = Result<(), Box<dyn std::error::Error>>;

fn draft(name: &str) -> Envelope {
    Envelope::draft(
        &format!("demo.{name}.entity"),
        "entity",
        "demo",
        name,
        "1.0.0",
    )
}

fn object(name: &str, id: &str) -> Value {
    json!({"name":format!("demo.{name}"),"conceptId":id,"properties":[primitive_property("code","text")]})
}

fn admit(candidates: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check_artifact_set(
        candidates,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base,
            tenant: None,
        },
    )
    .into_iter()
    .filter(Diagnostic::is_error)
    .collect()
}

fn conflict(errors: &[Diagnostic]) {
    assert!(
        errors.iter().any(|d| d.code == codes::CONCEPT_CONFLICT
            && d.span
                .as_ref()
                .is_some_and(|s| s.pointer == "/payload/objectType/conceptId")),
        "{errors:?}"
    );
}

#[test]
fn compiled_owners_cannot_rename_or_waive_a_collision() -> Test {
    let owner: ArtifactEnvelope =
        serde_json::from_value(draft("Party").payload(entity(object("Party", "canon.Party"))))?;
    let mut renamed = object("Contact", "canon.Party");
    for waived in [false, true] {
        if waived {
            renamed["distinctFrom"] = json!([{"target":"demo.Party","reason":"separate records"}]);
        }
        let other: ArtifactEnvelope =
            serde_json::from_value(draft("Contact").payload(entity(renamed.clone())))?;
        let pair = [owner.clone(), other.clone()];
        conflict(&admit(&pair, &[]));
        conflict(&admit(&[other], std::slice::from_ref(&owner)));
        let forward = admit(&[], &pair);
        conflict(&forward);
        let [first, second] = pair;
        assert_eq!(forward, admit(&[], &[second, first]));
    }
    Ok(())
}

#[test]
fn diamond_reuses_one_canonical_pin_and_refuses_version_or_payload_drift() -> Test {
    let mut body = object("Party", "canon.Party");
    let owner: ArtifactEnvelope =
        serde_json::from_value(draft("Party").payload(entity(body.clone())))?;
    let import = |name| {
        serde_json::from_value::<ArtifactEnvelope>(
            draft(name)
                .depending_on(json!([dependency(&owner.artifact_id, "entity", "1.0.0")]))
                .payload(entity(json!({"name":format!("demo.{name}")}))),
        )
    };
    let imports = [import("Left")?, import("Right")?];
    let base = [owner.clone(), owner.clone()];
    let context = EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: &base,
        tenant: None,
    };
    let checked = ConceptOwnership::validate(&imports, &context).map_err(|d| format!("{d:?}"))?;
    assert_eq!(
        checked.owner(&owner.scope, &ConceptId("canon.Party".into())),
        Some(&ArtifactRef::of(&owner)?)
    );
    assert_eq!(admit(&imports, &base), vec![]);
    let mut version = owner.clone();
    version.version = "2.0.0".into();
    body["description"] = json!("changed");
    let changed = serde_json::from_value(draft("Party").payload(entity(body)))?;
    for different in [version, changed] {
        conflict(&admit(&imports, &[owner.clone(), different]));
    }
    Ok(())
}

#[test]
fn visibility_includes_combined_scopes_but_keeps_workspaces_independent() -> Test {
    let scoped = |name, scope, id| {
        serde_json::from_value::<ArtifactEnvelope>(
            draft(name).scoped(scope).payload(entity(object(name, id))),
        )
    };
    let left = scoped("Party", json!({"workspaceId":"one"}), "canon.Party")?;
    let right = scoped("Contact", json!({"workspaceId":"two"}), "canon.Party")?;
    let unrelated = scoped("Asset", json!({"workspaceId":"one"}), "core.Asset")?;
    assert!(admit(&[left.clone(), right, unrelated], &[]).is_empty());
    let hidden = scoped("Other", json!({"workspaceId":"one"}), "canon.Party")?;
    let isolated = scoped("Isolated", json!({"workspaceId":"two"}), "canon.Party")?;
    assert!(admit(&[isolated], &[left.clone(), hidden]).is_empty());
    let environment = scoped("Person", json!({"environmentId":"dev"}), "canon.Party")?;
    let both = scoped(
        "Consumer",
        json!({"environmentId":"dev","workspaceId":"one"}),
        "demo.Consumer",
    )?;
    conflict(&admit(&[both], &[left, environment]));
    Ok(())
}

#[test]
fn tenant_extensions_are_additive_and_never_own_keys() -> Test {
    let base = [serde_json::from_value(
        draft("Party").payload(entity(object("Party", "canon.Party"))),
    )?];
    let context = EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: &base,
        tenant: Some(TenantLayer {
            tenant_id: "tenant",
            namespace: &ExtensionNamespace("local".into()),
        }),
    };
    let extension = |name, body| {
        serde_json::from_value::<ArtifactEnvelope>(
            draft(name)
                .scoped(json!({"tenantId":"tenant"}))
                .payload(entity_extension(body)),
        )
    };
    let body = json!({"namespace":"local","target":"demo.Party","properties":[primitive_property("local__note","text")]});
    let valid = extension("Note", body.clone())?;
    let check = |items: &[ArtifactEnvelope]| {
        check_artifact_set(items, &context)
            .into_iter()
            .filter(Diagnostic::is_error)
            .collect::<Vec<_>>()
    };
    assert_eq!(check(std::slice::from_ref(&valid)), vec![]);
    assert!(!check(&[valid, extension("Copy", body.clone())?]).is_empty());
    for (field, value) in [
        ("target", json!("demo.Absent")),
        ("identity", json!([])),
        ("properties", json!([primitive_property("code", "text")])),
    ] {
        let mut bad = body.clone();
        bad[field] = value;
        assert!(!check(&[extension("Bad", bad)?]).is_empty());
    }
    Ok(())
}

#[test]
fn invalid_ids_cycles_dangling_parents_and_changed_inherited_keys_refuse() -> Test {
    let mut parent = object("Party", "canon.Party");
    parent["identity"] = json!([{"name":"primary","properties":["code"]}]);
    let mut child = object("Person", "demo.Person");
    child["extends"] = json!("demo.Party");
    child["properties"] = json!([primitive_property("email", "text")]);
    let check = |p: Value, c: Value| -> Result<_, serde_json::Error> {
        Ok(admit(
            &[serde_json::from_value(draft("Person").payload(entity(c)))?],
            &[serde_json::from_value(draft("Party").payload(entity(p)))?],
        ))
    };
    assert!(check(parent.clone(), child.clone())?.is_empty());
    for (field, value, code) in [
        (
            "identity",
            json!([{"name":"primary","properties":["email"]}]),
            codes::DUPLICATE_KEY_NAME,
        ),
        (
            "properties",
            json!([primitive_property("code", "boolean")]),
            codes::OVERRIDE_TYPE_MISMATCH,
        ),
        ("extends", json!("demo.Missing"), codes::UNKNOWN_SUPERTYPE),
        ("conceptId", json!("blank"), codes::INVALID_NAME),
    ] {
        let mut changed = child.clone();
        changed[field] = value;
        assert!(
            check(parent.clone(), changed)?
                .iter()
                .any(|d| d.code == code)
        );
    }
    parent["extends"] = json!("demo.Person");
    assert!(
        check(parent, child)?
            .iter()
            .any(|d| d.code == codes::INHERITANCE_CYCLE)
    );
    Ok(())
}
