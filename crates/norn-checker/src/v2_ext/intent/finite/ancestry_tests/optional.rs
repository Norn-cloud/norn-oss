use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::{Shape, entity, infer, resolve, stored_bool};

fn enum_ty(values: &[&str]) -> CoreType {
    CoreType::Enum {
        values: values.iter().map(|value| (*value).to_owned()).collect(),
    }
}

fn stored_enum(id: &str, values: &[&str], default: Option<Value>, nullable: bool) -> Value {
    let options: Vec<_> = values
        .iter()
        .map(|value| json!({ "value": value }))
        .collect();
    let mut field = json!({
        "id": id,
        "type": { "kind": "enum", "values": options },
    });
    if let Some(value) = default {
        field["default"] = value;
    }
    if nullable {
        field["constraints"] = json!({ "nullable": true });
    }
    field
}

fn linked_child(parent: &str, links: Option<Value>) -> Value {
    let mut child = entity(
        "Child",
        Some(parent),
        json!([]),
        Some(json!({ "flag": { "type": CoreType::Bool } })),
    );
    if let Some(value) = links {
        child["extensions"]["norn.v2/1.0.0"]["object"]["links"] = value;
    }
    child
}

#[test]
fn untyped_parent_enum_allows_exact_non_optional_string_default() {
    let ty = enum_ty(&["company", "person"]);
    let typed = json!({ "kind": { "type": ty } });
    let expected = Shape::from([("kind".to_owned(), ty)]);
    let parent = entity(
        "Parent",
        None,
        json!([stored_enum(
            "kind",
            &["person", "company"],
            Some(json!("company")),
            false,
        )]),
        None,
    );
    let inherited = entity("Child", Some("Parent"), json!([]), Some(typed.clone()));
    let restated = entity(
        "Child",
        Some("Parent"),
        json!([stored_enum("kind", &["company", "person"], None, false)]),
        Some(typed.clone()),
    );
    for child in [&inherited, &restated] {
        assert_eq!(infer(child, vec![&parent]), Ok(expected.clone()));
        assert_eq!(resolve(child, vec![&parent]), Ok(expected.clone()));
    }

    let root = entity(
        "Root",
        None,
        json!([stored_enum(
            "kind",
            &["person", "company"],
            Some(json!("person")),
            false,
        )]),
        None,
    );
    let mid = entity("Parent", Some("Root"), json!([]), Some(typed));
    assert_eq!(resolve(&inherited, vec![&mid, &root]), Ok(expected));
}

#[test]
fn rejects_invalid_enum_defaults_and_typed_inherited_defaults() {
    let ty = enum_ty(&["company", "person"]);
    let typed = json!({ "kind": { "type": ty } });
    let inherited = entity("Child", Some("Parent"), json!([]), Some(typed.clone()));
    let restated = entity(
        "Child",
        Some("Parent"),
        json!([stored_enum("kind", &["company", "person"], None, false)]),
        Some(typed.clone()),
    );

    for bad_default in [
        json!("other"),
        json!(true),
        json!(1),
        Value::Null,
        json!(["company"]),
        json!({}),
    ] {
        let parent = entity(
            "Parent",
            None,
            json!([stored_enum(
                "kind",
                &["company", "person"],
                Some(bad_default),
                false,
            )]),
            None,
        );
        for child in [&inherited, &restated] {
            assert_eq!(infer(child, vec![&parent]), Ok(Shape::new()));
            assert!(resolve(child, vec![&parent]).is_err());
        }
    }

    for values in [&["company"][..], &["company", "person", "system"][..]] {
        let parent = entity(
            "Parent",
            None,
            json!([stored_enum("kind", values, Some(json!("company")), false)]),
            None,
        );
        for child in [&inherited, &restated] {
            assert_eq!(infer(child, vec![&parent]), Ok(Shape::new()));
            assert!(resolve(child, vec![&parent]).is_err());
        }
    }

    let opt_ty = CoreType::Option {
        inner: Box::new(ty),
    };
    let nullable_parent = entity(
        "Parent",
        None,
        json!([stored_enum(
            "kind",
            &["company", "person"],
            Some(json!("company")),
            true,
        )]),
        None,
    );
    let nullable_inherited = entity(
        "Child",
        Some("Parent"),
        json!([]),
        Some(json!({ "kind": { "type": opt_ty } })),
    );
    let nullable_restated = entity(
        "Child",
        Some("Parent"),
        json!([stored_enum("kind", &["company", "person"], None, true)]),
        Some(json!({ "kind": { "type": opt_ty } })),
    );
    for child in [&nullable_inherited, &nullable_restated] {
        assert_eq!(infer(child, vec![&nullable_parent]), Ok(Shape::new()));
        assert!(resolve(child, vec![&nullable_parent]).is_err());
    }

    let typed_enum_parent = entity(
        "Parent",
        None,
        json!([stored_enum(
            "kind",
            &["company", "person"],
            Some(json!("company")),
            false,
        )]),
        Some(typed),
    );
    for child in [&inherited, &restated] {
        assert_eq!(infer(child, vec![&typed_enum_parent]), Ok(Shape::new()));
        assert!(resolve(child, vec![&typed_enum_parent]).is_err());
    }

    let typed_bool_parent = entity(
        "Parent",
        None,
        json!([{ "id": "flag", "type": { "kind": "boolean" }, "default": true }]),
        Some(json!({ "flag": { "type": CoreType::Bool } })),
    );
    let bool_child = linked_child("Parent", None);
    assert!(resolve(&bool_child, vec![&typed_bool_parent]).is_err());
}

#[test]
fn allows_untouched_optional_many_to_one_non_self_links_from_untyped_parent() {
    let many_to_one = json!({ "from": "many", "to": "one" });
    let expected = Shape::from([("flag".to_owned(), CoreType::Bool)]);

    let mut base = entity("Base", None, json!([stored_bool("flag")]), None);
    base["objectType"]["links"] =
        json!([{ "id": "owner", "target": "Owner", "cardinality": many_to_one }]);
    let child = linked_child(
        "Base",
        Some(json!({ "owner": { "target": "Owner", "cardinality": many_to_one } })),
    );
    assert_eq!(resolve(&child, vec![&base]), Ok(expected.clone()));

    let mut both_base = entity("Base", None, json!([stored_bool("flag")]), None);
    both_base["objectType"]["links"] = json!([
        { "id": "parent", "target": "Base", "cardinality": many_to_one, "acyclic": true },
        { "id": "owner", "target": "Owner", "cardinality": many_to_one },
    ]);
    let both_child = linked_child(
        "Base",
        Some(json!({
            "parent": { "target": "Base", "cardinality": many_to_one },
            "owner": { "target": "Owner", "cardinality": many_to_one },
        })),
    );
    assert_eq!(resolve(&both_child, vec![&both_base]), Ok(expected.clone()));

    let mut root = entity("Root", None, json!([stored_bool("flag")]), None);
    root["objectType"]["links"] =
        json!([{ "id": "owner", "target": "Owner", "cardinality": many_to_one }]);
    let mut mid = entity(
        "Parent",
        Some("Root"),
        json!([]),
        Some(json!({ "flag": { "type": CoreType::Bool } })),
    );
    mid["extensions"]["norn.v2/1.0.0"]["object"]["links"] =
        json!({ "owner": { "target": "Owner", "cardinality": many_to_one } });
    let chain_child = linked_child(
        "Parent",
        Some(json!({ "owner": { "target": "Owner", "cardinality": many_to_one } })),
    );
    assert_eq!(resolve(&chain_child, vec![&mid, &root]), Ok(expected));
}

#[test]
fn rejects_invalid_non_self_inherited_links_and_mismatched_child_links() {
    let many_to_one = json!({ "from": "many", "to": "one" });
    let required = json!({ "from": "many", "to": "one", "required": true });
    let one_to_one = json!({ "from": "one", "to": "one" });
    let one_to_many = json!({ "from": "one", "to": "many" });
    let many_to_many = json!({ "from": "many", "to": "many" });

    for (stored_link, declared_links) in [
        (
            json!({ "id": "owner", "target": "", "cardinality": many_to_one }),
            json!({ "owner": { "target": "", "cardinality": many_to_one } }),
        ),
        (
            json!({ "id": "owner", "target": "Owner", "cardinality": required }),
            json!({ "owner": { "target": "Owner", "cardinality": required } }),
        ),
        (
            json!({ "id": "owner", "target": "Owner", "cardinality": many_to_one, "inverse": "items" }),
            json!({ "owner": { "target": "Owner", "cardinality": many_to_one } }),
        ),
        (
            json!({ "id": "owner", "target": "Owner", "cardinality": many_to_one, "acyclic": true }),
            json!({ "owner": { "target": "Owner", "cardinality": many_to_one } }),
        ),
        (
            json!({ "id": "owner", "target": "Owner", "cardinality": one_to_one }),
            json!({ "owner": { "target": "Owner", "cardinality": one_to_one } }),
        ),
        (
            json!({ "id": "owner", "target": "Owner", "cardinality": one_to_many }),
            json!({ "owner": { "target": "Owner", "cardinality": one_to_many } }),
        ),
        (
            json!({ "id": "owner", "target": "Owner", "cardinality": many_to_many }),
            json!({ "owner": { "target": "Owner", "cardinality": many_to_many } }),
        ),
        (
            json!({ "id": "owner", "target": "Owner", "cardinality": many_to_one, "properties": [stored_bool("note")] }),
            json!({ "owner": { "target": "Owner", "cardinality": many_to_one } }),
        ),
        (
            json!({ "id": "flag", "target": "Owner", "cardinality": many_to_one }),
            json!({ "flag": { "target": "Owner", "cardinality": many_to_one } }),
        ),
    ] {
        let mut base = entity("Base", None, json!([stored_bool("flag")]), None);
        base["objectType"]["links"] = json!([stored_link]);
        let child = linked_child("Base", Some(declared_links));
        assert!(resolve(&child, vec![&base]).is_err());
    }

    let mut base = entity("Base", None, json!([stored_bool("flag")]), None);
    base["objectType"]["links"] =
        json!([{ "id": "owner", "target": "Owner", "cardinality": many_to_one }]);
    for declared in [
        None,
        Some(json!({})),
        Some(json!({ "other": { "target": "Owner", "cardinality": many_to_one } })),
        Some(json!({ "owner": { "target": "Other", "cardinality": many_to_one } })),
        Some(json!({ "owner": { "target": "Owner", "cardinality": one_to_one } })),
        Some(json!({
            "owner": { "target": "Owner", "cardinality": many_to_one },
            "extra": { "target": "Extra", "cardinality": many_to_one },
        })),
    ] {
        let child = linked_child("Base", declared);
        assert!(resolve(&child, vec![&base]).is_err());
    }

    let mut typed_parent = entity(
        "Parent",
        None,
        json!([stored_bool("flag")]),
        Some(json!({ "flag": { "type": CoreType::Bool } })),
    );
    typed_parent["objectType"]["links"] =
        json!([{ "id": "owner", "target": "Owner", "cardinality": many_to_one }]);
    typed_parent["extensions"]["norn.v2/1.0.0"]["object"]["links"] =
        json!({ "owner": { "target": "Owner", "cardinality": many_to_one } });
    let child = linked_child(
        "Parent",
        Some(json!({ "owner": { "target": "Owner", "cardinality": many_to_one } })),
    );
    assert!(resolve(&child, vec![&typed_parent]).is_err());
}
