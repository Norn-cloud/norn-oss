mod complete;
mod optional;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::{EXT, Shape, Subject, at, declared_fields};

fn stored_bool(id: &str) -> Value {
    json!({ "id": id, "type": { "kind": "boolean" } })
}

pub(super) fn entity(
    name: &str,
    extends: Option<&str>,
    stored: Value,
    typed: Option<Value>,
) -> Value {
    let mut object_type = json!({ "name": name });
    object_type["properties"] = stored;
    if let Some(parent) = extends {
        object_type["extends"] = json!(parent);
    }
    let mut payload = json!({ "objectType": object_type });
    if let Some(properties) = typed {
        let mut object = json!({ "name": name, "properties": properties });
        if let Some(parent) = extends {
            object["extends"] = json!(parent);
        }
        payload["extensions"] = json!({ "norn.v2/1.0.0": { "object": object } });
    }
    payload
}

fn child_row(override_flag: bool) -> Value {
    let stored = if override_flag {
        json!([stored_bool("local"), stored_bool("flag")])
    } else {
        json!([stored_bool("local")])
    };
    entity(
        "Child",
        Some("Parent"),
        stored,
        Some(json!({
            "local": { "type": CoreType::Bool },
            "flag": { "type": CoreType::Bool },
        })),
    )
}

fn child_subject<'a>(child: &'a Value, ancestors: Vec<&'a Value>) -> Subject<'a> {
    Subject {
        name: "Child",
        artifact: "art.child",
        payload: child,
        ancestors,
        candidate: true,
        laws: BTreeMap::new(),
        inherited: BTreeMap::new(),
        writers: BTreeMap::new(),
        reads: BTreeSet::new(),
        boundaries: BTreeSet::new(),
    }
}

fn resolve<'a>(child: &'a Value, ancestors: Vec<&'a Value>) -> Result<Shape, String> {
    super::properties(&child_subject(child, ancestors), None)
}

fn infer<'a>(child: &'a Value, ancestors: Vec<&'a Value>) -> Result<Shape, String> {
    declared_fields(
        &child_subject(child, ancestors),
        at(at(child, EXT), "/object"),
        at(child, "/objectType"),
        true,
        None,
    )
}

fn shape(keys: &[&str]) -> Shape {
    keys.iter()
        .map(|key| ((*key).to_owned(), CoreType::Bool))
        .collect()
}

#[test]
fn omitted_empty_storage_keeps_inherited_fields_but_malformed_storage_does_not() {
    let typed = json!({"flag": {"type": CoreType::Bool}});
    let parent = entity(
        "Parent",
        None,
        json!([stored_bool("flag")]),
        Some(typed.clone()),
    );
    let mut mid = entity("Mid", Some("Parent"), json!([]), Some(typed.clone()));
    let mut child = entity("Child", Some("Mid"), json!([]), Some(typed));
    for payload in [&mut mid, &mut child] {
        assert!(
            payload
                .get_mut("objectType")
                .and_then(Value::as_object_mut)
                .and_then(|object| object.remove("properties"))
                .is_some()
        );
    }
    assert_eq!(infer(&child, vec![&mid, &parent]), Ok(shape(&["flag"])));
    for invalid in [Value::Null, json!({}), json!("unresolved")] {
        mid["objectType"]["properties"] = invalid.clone();
        assert!(infer(&child, vec![&mid, &parent]).is_err());
        assert!(
            mid.get_mut("objectType")
                .and_then(Value::as_object_mut)
                .and_then(|row| row.remove("properties"))
                .is_some()
        );
        child["objectType"]["properties"] = invalid;
        assert!(infer(&child, vec![&mid, &parent]).is_err());
        assert!(
            child
                .get_mut("objectType")
                .and_then(Value::as_object_mut)
                .and_then(|row| row.remove("properties"))
                .is_some()
        );
    }
}

#[test]
fn local_enum_can_repeat_a_plain_legacy_domain_only_in_full() {
    let ty = CoreType::Enum {
        values: BTreeSet::from(["company".to_owned(), "person".to_owned()]),
    };
    let identity = |values: &[&str]| {
        let options: Vec<_> = values.iter().map(|value| json!({"value":value})).collect();
        json!([{"id":"kind", "type":{"kind":"enum", "values":options}}])
    };
    let local = identity(&["company", "person"]);
    let typed = json!({"kind":{"type":ty}});
    let child = entity("Child", Some("Parent"), local.clone(), Some(typed.clone()));
    let legacy = entity("Parent", None, identity(&["person", "company"]), None);
    assert_eq!(
        infer(&child, vec![&legacy]),
        Ok(Shape::from([("kind".to_owned(), ty)]))
    );
    for parent in [
        entity("Parent", None, identity(&["company"]), None),
        entity(
            "Parent",
            None,
            identity(&["person", "company", "system"]),
            None,
        ),
        entity("Parent", None, identity(&["company", "company"]), None),
        entity("Parent", None, local, Some(typed)),
    ] {
        assert_eq!(infer(&child, vec![&parent]), Ok(Shape::new()));
    }
}

#[test]
fn plain_legacy_text_can_be_refined_without_accepting_computed_or_typed_overrides() {
    let ty = CoreType::Text { max_bytes: 64 };
    let text = json!({"id":"code", "type":{"kind":"text"}});
    let child = entity(
        "Child",
        Some("Parent"),
        json!([text]),
        Some(json!({"code":{"type":ty}})),
    );
    let legacy = entity("Parent", None, json!([text]), None);
    assert_eq!(
        infer(&child, vec![&legacy]),
        Ok(Shape::from([("code".into(), ty.clone())]))
    );
    let typed = entity(
        "Parent",
        None,
        json!([text]),
        Some(json!({"code":{"type":ty}})),
    );
    let computed = entity(
        "Parent",
        None,
        json!([{"id":"code", "type":{"kind":"text"}, "computed":{}}]),
        None,
    );
    let absent = entity("Parent", None, json!([]), Some(json!({"code":{"type":ty}})));
    for parent in [&typed, &computed, &absent] {
        assert_eq!(infer(&child, vec![parent]), Ok(Shape::new()));
    }
}

#[test]
fn retains_plain_and_default_true_inherited_bool_from_unique_ancestor() {
    let child = child_row(false);
    let parent = entity("Parent", None, json!([stored_bool("flag")]), None);
    let mid = entity("Parent", Some("Grandparent"), json!([]), None);
    let grandparent = entity(
        "Grandparent",
        None,
        json!([{ "id": "flag", "type": { "kind": "boolean" }, "default": true }]),
        None,
    );
    let expected = shape(&["local", "flag"]);
    assert_eq!(infer(&child, vec![&parent]), Ok(expected.clone()));
    assert_eq!(infer(&child, vec![&mid, &grandparent]), Ok(expected));
}

#[test]
fn excludes_invalid_inherited_fields_while_keeping_plain_local_field() {
    let child = child_row(false);
    let override_child = child_row(true);
    let local_only = shape(&["local"]);
    for prop in [
        json!({ "id": "flag", "type": { "kind": "boolean" }, "computed": { "body": {} } }),
        json!({ "id": "flag", "type": { "kind": "text" } }),
        json!({ "id": "flag", "type": { "kind": "boolean" }, "constraints": { "nullable": true } }),
        json!({ "id": "flag", "type": { "kind": "boolean" }, "extra": true }),
        json!({ "id": "flag", "type": { "kind": "boolean" }, "default": "true" }),
    ] {
        let parent = entity("Parent", None, json!([prop]), None);
        assert_eq!(infer(&child, vec![&parent]), Ok(local_only.clone()));
    }
    let grand = entity("Grandparent", None, json!([stored_bool("flag")]), None);
    let redefined = entity(
        "Parent",
        Some("Grandparent"),
        json!([stored_bool("flag")]),
        None,
    );
    let plain_parent = entity("Parent", None, json!([stored_bool("flag")]), None);
    let mismatched_typed = entity(
        "Parent",
        Some("Grandparent"),
        json!([]),
        Some(json!({ "flag": { "type": CoreType::Text { max_bytes: 16 } } })),
    );
    for (row, ancestors) in [
        (&child, vec![&redefined, &grand]),
        (&override_child, vec![&plain_parent]),
        (&child, vec![&mismatched_typed, &grand]),
    ] {
        assert_eq!(infer(row, ancestors), Ok(local_only.clone()));
    }
}

#[test]
fn excludes_unresolved_inherited_donor_while_keeping_plain_local_field() {
    let child = child_row(false);
    let parent = entity("Parent", None, json!([]), None);
    assert_eq!(infer(&child, vec![&parent]), Ok(shape(&["local"])));
}

#[test]
fn inherited_plain_text_from_typed_parent_narrowing_legacy_root() {
    let code = |max_bytes| CoreType::Text { max_bytes };
    let typed =
        |name, base, storage, ty| entity(name, base, storage, Some(json!({"code":{"type":ty}})));
    let text = json!({"id":"code","type":{"kind":"text"}});
    let computed = json!({"id":"code","type":{"kind":"text"},"computed":{}});
    let root = entity("Root", None, json!([text]), None);
    let parent = typed("Parent", Some("Root"), json!([text]), code(64));
    let child = typed("Child", Some("Parent"), json!([]), code(64));
    assert_eq!(
        infer(&child, vec![&parent, &root]),
        Ok(Shape::from([("code".into(), code(64))]))
    );

    let narrower_child = typed("Child", Some("Parent"), json!([]), code(32));
    let wider_child = typed("Child", Some("Parent"), json!([]), code(128));
    let computed_parent = typed("Parent", Some("Root"), json!([computed]), code(64));
    let computed_root = entity("Root", None, json!([computed]), None);
    let absent_parent = typed("Parent", None, json!([]), code(64));
    let empty_root = entity("Root", None, json!([]), None);
    let absent_over_empty = typed("Parent", Some("Root"), json!([]), code(64));
    let bool_stored_parent = typed(
        "Parent",
        Some("Root"),
        json!([stored_bool("code")]),
        code(64),
    );
    let bool_typed_parent = typed("Parent", Some("Root"), json!([text]), CoreType::Bool);
    let narrow_typed_parent = typed("Parent", Some("Root"), json!([text]), code(32));
    let mid = typed("Mid", Some("Root"), json!([text]), code(64));
    let second_typed_override = typed("Parent", Some("Mid"), json!([text]), code(64));
    let child_with_local = typed("Child", Some("Parent"), json!([text]), code(64));
    let typed_root = typed("Root", None, json!([text]), code(64));
    let legacy_mid = entity("Mid", Some("Root"), json!([text]), None);
    let legacy_after_typed = entity("Parent", Some("Mid"), json!([text]), None);

    for (row, ancestors) in [
        (&narrower_child, vec![&parent, &root]),
        (&wider_child, vec![&parent, &root]),
        (&child, vec![&computed_parent, &root]),
        (&child, vec![&parent, &computed_root]),
        (&child, vec![&absent_parent]),
        (&child, vec![&absent_over_empty, &empty_root]),
        (&child, vec![&absent_over_empty, &root]),
        (&child, vec![&bool_stored_parent, &root]),
        (&child, vec![&bool_typed_parent, &root]),
        (&child, vec![&narrow_typed_parent, &root]),
        (&child, vec![&second_typed_override, &mid, &root]),
        (&child_with_local, vec![&parent, &root]),
        (&child, vec![&parent, &typed_root]),
        (&child, vec![&second_typed_override, &legacy_mid, &root]),
        (&child, vec![&legacy_after_typed, &mid, &root]),
    ] {
        assert_eq!(infer(row, ancestors), Ok(Shape::new()));
    }
}

#[test]
fn nullable_legacy_integer_needs_an_explicit_stored_range() {
    let root = entity(
        "Root",
        None,
        json!([{
            "id":"order","type":{"kind":"integer"},"constraints":{"nullable":true}
        }]),
        None,
    );
    let ty = CoreType::Option {
        inner: Box::new(CoreType::Int(norn_ir::v2::ty::IntRange { lo: -2, hi: 4 })),
    };
    let typed = json!({"order":{"type":ty}});
    let bounded = json!({"id":"order","type":{"kind":"integer"},"constraints":{"nullable":true,"min":"-2","max":"4"}});
    let child = entity("Child", Some("Root"), json!([bounded]), Some(typed.clone()));
    assert_eq!(
        infer(&child, vec![&root]),
        Ok(Shape::from([("order".into(), ty)]))
    );
    let partial = entity("Child", Some("Root"), json!([]), Some(typed.clone()));
    let wider = entity(
        "Child",
        Some("Root"),
        json!([{
            "id":"order","type":{"kind":"integer"},"constraints":{"nullable":true,"min":"-2","max":"5"}
        }]),
        Some(typed),
    );
    for row in [&partial, &wider] {
        assert_eq!(infer(row, vec![&root]), Ok(Shape::new()));
    }
}

#[test]
fn optional_plain_legacy_text_refinement_requires_matching_nullability() {
    let ty = CoreType::Text { max_bytes: 64 };
    let opt_ty = CoreType::Option {
        inner: Box::new(ty.clone()),
    };
    let plain_text = json!({ "id": "code", "type": { "kind": "text" } });
    let nullable_text = json!({
        "id": "code",
        "type": { "kind": "text" },
        "constraints": { "nullable": true },
    });
    let legacy_nullable = entity("Parent", None, json!([nullable_text]), None);
    let nullable_child = entity(
        "Child",
        Some("Parent"),
        json!([nullable_text]),
        Some(json!({ "code": { "type": opt_ty } })),
    );
    assert_eq!(
        infer(&nullable_child, vec![&legacy_nullable]),
        Ok(Shape::from([("code".into(), opt_ty.clone())]))
    );

    let legacy_plain = entity("Parent", None, json!([plain_text]), None);
    let plain_child = entity(
        "Child",
        Some("Parent"),
        json!([plain_text]),
        Some(json!({ "code": { "type": ty } })),
    );
    let stored_nullable_typed_plain = entity(
        "Child",
        Some("Parent"),
        json!([nullable_text]),
        Some(json!({ "code": { "type": ty } })),
    );
    let stored_plain_typed_opt = entity(
        "Child",
        Some("Parent"),
        json!([plain_text]),
        Some(json!({ "code": { "type": opt_ty } })),
    );
    let typed_nullable = entity(
        "Parent",
        None,
        json!([nullable_text]),
        Some(json!({ "code": { "type": opt_ty } })),
    );
    for (row, parent) in [
        (&nullable_child, &legacy_plain),
        (&plain_child, &legacy_nullable),
        (&stored_nullable_typed_plain, &legacy_nullable),
        (&stored_plain_typed_opt, &legacy_nullable),
        (&nullable_child, &typed_nullable),
    ] {
        assert_eq!(infer(row, vec![parent]), Ok(Shape::new()));
    }
}
