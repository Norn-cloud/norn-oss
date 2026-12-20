use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::{EXT, Shape, Subject, at, declared_fields};

fn stored_bool(id: &str) -> Value {
    json!({ "id": id, "type": { "kind": "boolean" } })
}

fn entity(name: &str, extends: Option<&str>, stored: Value, typed: Option<Value>) -> Value {
    let mut object_type = json!({ "name": name, "properties": stored });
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

fn infer<'a>(child: &'a Value, ancestors: Vec<&'a Value>) -> Result<Shape, String> {
    let subject = Subject {
        name: "Child",
        artifact: "art.child",
        payload: child,
        ancestors,
        candidate: true,
        laws: BTreeMap::new(),
        writers: BTreeMap::new(),
        reads: BTreeSet::new(),
        boundaries: BTreeSet::new(),
    };
    declared_fields(
        &subject,
        at(at(child, EXT), "/object"),
        at(child, "/objectType"),
        true,
    )
}

fn shape(keys: &[&str]) -> Shape {
    keys.iter()
        .map(|key| ((*key).to_owned(), CoreType::Bool))
        .collect()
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
