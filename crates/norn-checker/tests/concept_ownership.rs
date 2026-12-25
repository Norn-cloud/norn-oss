use std::collections::BTreeSet;

use norn_checker::entity_artifacts::ConceptOwnership;
use norn_checker::object_types::codes;
use norn_checker::receipt::ArtifactRef;
use norn_checker::{Diagnostic, EntityArtifactSetContext, TenantLayer, check_artifact_set};
use norn_ir::{ArtifactEnvelope, ConceptId, ExtensionNamespace};
use serde_json::{Value, json};

use crate::ir_fixture::{
    Envelope, demo_scope, dependency, entity, entity_extension, link, primitive_property, property,
};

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
    assert_eq!(admit(&[left.clone(), right, unrelated], &[]), vec![]);
    let hidden = scoped("Other", json!({"workspaceId":"one"}), "canon.Party")?;
    let isolated = scoped("Isolated", json!({"workspaceId":"two"}), "canon.Party")?;
    conflict(&admit(&[isolated], &[left.clone(), hidden]));
    let environment = scoped("Person", json!({"environmentId":"dev"}), "canon.Party")?;
    let org = scoped("OrgParty", json!({"orgId":"org_demo"}), "canon.Party")?;
    conflict(&admit(&[org.clone(), environment.clone()], &[]));
    conflict(&admit(std::slice::from_ref(&environment), &[org]));
    let broad = scoped("GlobalParty", json!({}), "canon.Party")?;
    let narrow = scoped("LocalParty", demo_scope(), "canon.Party")?;
    conflict(&admit(&[broad], &[narrow]));
    let both = scoped(
        "Consumer",
        json!({"environmentId":"dev","workspaceId":"one"}),
        "demo.Consumer",
    )?;
    conflict(&admit(&[both], &[left, environment]));
    Ok(())
}

#[test]
fn a_concrete_difference_in_any_scope_dimension_separates_owners() -> Test {
    for dimension in [
        "orgId",
        "tenantId",
        "workspaceId",
        "environmentId",
        "businessUnitId",
    ] {
        let scoped = |name, value: &str| {
            serde_json::from_value::<ArtifactEnvelope>(
                draft(name)
                    .scoped(json!({(dimension): value}))
                    .payload(entity(object(name, "canon.Party"))),
            )
        };
        let one = scoped("Party", "one")?;
        let two = scoped("Contact", "two")?;
        let other = scoped("Other", "one")?;
        let base = [one, two];
        assert_eq!(admit(&[], &base), vec![]);
        let context = EntityArtifactSetContext {
            base: &base,
            registry: &BTreeSet::new(),
            tenant: None,
        };
        let checked = ConceptOwnership::validate(&[], &context).map_err(|d| format!("{d:?}"))?;
        let id = ConceptId("canon.Party".into());
        assert!(checked.owner(&norn_ir::ScopeRef::default(), &id).is_none());
        for owner in &base {
            assert_eq!(
                checked.owner(&owner.scope, &id),
                Some(&ArtifactRef::of(owner)?)
            );
        }
        let [one, two] = base;
        conflict(&admit(&[], &[two, one, other]));
    }
    Ok(())
}

#[test]
fn tenant_extensions_are_additive_and_never_own_keys() -> Test {
    let base = [
        serde_json::from_value(draft("Party").payload(entity(object("Party", "canon.Party"))))?,
        serde_json::from_value(
            draft("Person").payload(entity(json!({"name":"demo.Person","extends":"demo.Party"}))),
        )?,
        serde_json::from_value(draft("Legacy").payload(entity(json!({"name":"demo.Legacy"}))))?,
    ];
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
    let duplicate = check(&[valid, extension("Copy", body.clone())?]);
    assert!(
        duplicate
            .iter()
            .any(|d| d.code == codes::DUPLICATE_PROPERTY_ID),
        "{duplicate:?}"
    );
    let legacy = json!({"namespace":"local","target":"demo.Legacy","properties":[primitive_property("local__flag","text")]});
    assert_eq!(
        check(&[
            extension("First", legacy.clone())?,
            extension("Second", legacy)?
        ]),
        vec![]
    );
    for (target, governed) in [("demo.Legacy", false), ("demo.Person", true)] {
        let mut relation = link("local__owner", target, "one", "many");
        relation["inverse"] = json!("items");
        let body = json!({"namespace":"local","target":"demo.Legacy","links":[relation]});
        let errors = check(&[extension("Relate", body)?]);
        if governed {
            assert!(errors.iter().any(|d| d.code == codes::UNNAMESPACED_MEMBER));
        } else {
            assert!(errors.is_empty(), "{errors:?}");
        }
    }
    for (field, value, code) in [
        (
            "target",
            json!("demo.Absent"),
            codes::UNKNOWN_EXTENSION_TARGET,
        ),
        ("identity", json!([]), "entity.validation.invalid_payload"),
        (
            "properties",
            json!([primitive_property("code", "text")]),
            codes::UNNAMESPACED_MEMBER,
        ),
    ] {
        let mut bad = body.clone();
        bad[field] = value;
        let errors = check(&[extension("Bad", bad)?]);
        assert!(errors.iter().any(|d| d.code == code), "{field}: {errors:?}");
    }
    Ok(())
}

#[test]
fn named_key_components_follow_the_visible_constraint_chain() -> Test {
    let mut party = object("Party", "canon.Party");
    party["properties"] = json!([property("code", json!({"kind":"ref","name":"demo.code"}))]);
    party["identity"] = json!([{"name":"primary","properties":["code"]}]);
    let owner = serde_json::from_value(draft("Party").payload(entity(party)))?;
    for nullable in [false, true] {
        let catalog = serde_json::from_value(draft("Types").payload(json!({
            "entityVersion":"2.0","propertyTypes":[
                {"name":"demo.code","type":{"kind":"ref","name":"demo.label"}},
                {"name":"demo.label","type":{"kind":"text"},"constraints":{"nullable":nullable}}
            ]
        })))?;
        let errors = admit(std::slice::from_ref(&owner), &[catalog]);
        if nullable {
            assert!(
                errors
                    .iter()
                    .any(|d| d.code == codes::NULLABLE_KEY_COMPONENT),
                "{errors:?}"
            );
        } else {
            assert!(errors.is_empty(), "{errors:?}");
        }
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
    assert_eq!(check(parent.clone(), child.clone())?, vec![]);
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
