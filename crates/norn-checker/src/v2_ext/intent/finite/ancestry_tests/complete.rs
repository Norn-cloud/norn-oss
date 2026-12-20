use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::ty::{CoreType, IntRange};
use serde_json::{Value, json};

use super::super::{Shape, Subject};
use super::{entity, stored_bool};

fn resolve<'a>(child: &'a Value, ancestors: Vec<&'a Value>) -> Result<Shape, String> {
    let subject = Subject {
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
    };
    super::super::properties(&subject)
}

fn default_bool(id: &str) -> Value {
    json!({ "id": id, "type": { "kind": "boolean" }, "default": true })
}

fn stored_text(id: &str) -> Value {
    json!({ "id": id, "type": { "kind": "text" } })
}

fn text_ty(max_bytes: u32) -> CoreType {
    CoreType::Text { max_bytes }
}

fn valid_base_and_child() -> (Value, Value, Shape) {
    let code = text_ty(64);
    let base = entity(
        "Base",
        None,
        json!([default_bool("enabled"), stored_text("code")]),
        None,
    );
    let child = entity(
        "Child",
        Some("Base"),
        json!([stored_text("code"), stored_bool("local")]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "code": { "type": code },
            "local": { "type": CoreType::Bool },
        })),
    );
    let expected = Shape::from([
        ("code".into(), code),
        ("enabled".into(), CoreType::Bool),
        ("local".into(), CoreType::Bool),
    ]);
    (base, child, expected)
}

fn valid_chain() -> (Value, Value, Value, Shape) {
    let code = text_ty(64);
    let root = entity(
        "Root",
        None,
        json!([default_bool("enabled"), stored_text("code")]),
        None,
    );
    let parent = entity(
        "Parent",
        Some("Root"),
        json!([stored_text("code"), stored_bool("mid")]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "code": { "type": code },
            "mid": { "type": CoreType::Bool },
        })),
    );
    let child = entity(
        "Child",
        Some("Parent"),
        json!([]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "code": { "type": code },
            "mid": { "type": CoreType::Bool },
        })),
    );
    let expected = Shape::from([
        ("code".into(), code),
        ("enabled".into(), CoreType::Bool),
        ("mid".into(), CoreType::Bool),
    ]);
    (root, parent, child, expected)
}

#[test]
fn accepts_complete_inherited_scalar_row_and_chain() {
    let (base, child, expected) = valid_base_and_child();
    assert_eq!(resolve(&child, vec![&base]), Ok(expected));

    let (root, parent, child, chain_expected) = valid_chain();
    assert_eq!(
        resolve(&child, vec![&parent, &root]),
        Ok(chain_expected.clone())
    );

    let mut omitted_storage = child.clone();
    assert!(
        omitted_storage
            .get_mut("objectType")
            .and_then(Value::as_object_mut)
            .and_then(|object| object.remove("properties"))
            .is_some()
    );
    assert_eq!(
        resolve(&omitted_storage, vec![&parent, &root]),
        Ok(chain_expected.clone())
    );

    let with_local = entity(
        "Child",
        Some("Parent"),
        json!([stored_bool("local")]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "code": { "type": text_ty(64) },
            "mid": { "type": CoreType::Bool },
            "local": { "type": CoreType::Bool },
        })),
    );
    let mut expected_with_local = chain_expected;
    expected_with_local.insert("local".into(), CoreType::Bool);
    assert_eq!(
        resolve(&with_local, vec![&parent, &root]),
        Ok(expected_with_local)
    );
}

#[test]
fn rejects_omitted_inherited_fields() {
    let code = text_ty(64);
    let base = entity(
        "Base",
        None,
        json!([default_bool("enabled"), stored_text("code")]),
        None,
    );
    let omit_enabled = entity(
        "Child",
        Some("Base"),
        json!([stored_text("code"), stored_bool("local")]),
        Some(json!({
            "code": { "type": code },
            "local": { "type": CoreType::Bool },
        })),
    );
    let omit_code = entity(
        "Child",
        Some("Base"),
        json!([stored_bool("local")]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "local": { "type": CoreType::Bool },
        })),
    );
    for child in [&omit_enabled, &omit_code] {
        assert!(resolve(child, vec![&base]).is_err());
    }

    let root = entity(
        "Root",
        None,
        json!([stored_bool("enabled"), stored_bool("hidden")]),
        None,
    );
    let parent = entity(
        "Parent",
        Some("Root"),
        json!([stored_bool("mid")]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "hidden": { "type": CoreType::Bool },
            "mid": { "type": CoreType::Bool },
        })),
    );
    let omit_root_field = entity(
        "Child",
        Some("Parent"),
        json!([stored_bool("local")]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "mid": { "type": CoreType::Bool },
            "local": { "type": CoreType::Bool },
        })),
    );
    let omit_parent_field = entity(
        "Child",
        Some("Parent"),
        json!([stored_bool("local")]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "hidden": { "type": CoreType::Bool },
            "local": { "type": CoreType::Bool },
        })),
    );
    for child in [&omit_root_field, &omit_parent_field] {
        assert!(resolve(child, vec![&parent, &root]).is_err());
    }
}

#[test]
fn rejects_inherited_type_and_storage_collisions() {
    let code = text_ty(64);
    let base = entity(
        "Base",
        None,
        json!([default_bool("enabled"), stored_text("code")]),
        None,
    );
    let redeclared_bool = entity(
        "Child",
        Some("Base"),
        json!([
            stored_bool("enabled"),
            stored_text("code"),
            stored_bool("local")
        ]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "code": { "type": code },
            "local": { "type": CoreType::Bool },
        })),
    );
    let wrong_child_type = entity(
        "Child",
        Some("Base"),
        json!([stored_text("code"), stored_bool("local")]),
        Some(json!({
            "enabled": { "type": text_ty(16) },
            "code": { "type": code },
            "local": { "type": CoreType::Bool },
        })),
    );
    for child in [&redeclared_bool, &wrong_child_type] {
        assert!(resolve(child, vec![&base]).is_err());
    }

    let bool_root = entity("Root", None, json!([stored_bool("enabled")]), None);
    let dup_ancestor_storage = entity(
        "Parent",
        Some("Root"),
        json!([stored_bool("enabled")]),
        None,
    );
    let bool_child = entity(
        "Child",
        Some("Parent"),
        json!([]),
        Some(json!({ "enabled": { "type": CoreType::Bool } })),
    );
    assert!(resolve(&bool_child, vec![&dup_ancestor_storage, &bool_root]).is_err());
}

#[test]
fn rejects_disagreement_in_typed_ancestor_storage() {
    let root = entity(
        "Root",
        None,
        json!([stored_bool("enabled"), stored_text("code")]),
        None,
    );
    let derived = |name: &str, parent: &str, stored: Value, enabled: CoreType, width| {
        entity(
            name,
            Some(parent),
            stored,
            Some(json!({
                "enabled":{"type":enabled},"code":{"type":text_ty(width)}
            })),
        )
    };
    let mid = derived(
        "Mid",
        "Root",
        json!([stored_text("code")]),
        CoreType::Bool,
        64,
    );
    let redefined = derived(
        "Parent",
        "Mid",
        json!([stored_text("code")]),
        CoreType::Bool,
        64,
    );
    let wrong = derived(
        "Parent",
        "Root",
        json!([stored_text("code")]),
        text_ty(16),
        64,
    );
    let parent = derived(
        "Parent",
        "Root",
        json!([stored_text("code")]),
        CoreType::Bool,
        64,
    );
    let plain = derived("Child", "Parent", json!([]), CoreType::Bool, 64);
    assert!(resolve(&plain, vec![&redefined, &mid, &root]).is_err());
    assert!(resolve(&plain, vec![&wrong, &root]).is_err());
    assert!(resolve(&plain, vec![&parent, &root]).is_ok());
    for (stored, width) in [
        (json!([stored_text("code")]), 64),
        (json!([]), 32),
        (json!([]), 128),
    ] {
        let changed = derived("Child", "Parent", stored, CoreType::Bool, width);
        assert!(resolve(&changed, vec![&parent, &root]).is_err());
    }
}

#[test]
fn rejects_computed_fields_in_ancestors_or_child() {
    let (_, child, _) = valid_base_and_child();
    let computed_bool = json!({
        "id": "enabled",
        "type": { "kind": "boolean" },
        "computed": { "body": {} },
    });
    let computed_text = json!({
        "id": "code",
        "type": { "kind": "text" },
        "computed": {},
    });
    let extra_computed = json!({
        "id": "derived",
        "type": { "kind": "boolean" },
        "computed": { "body": {} },
    });
    for props in [
        json!([computed_bool, stored_text("code")]),
        json!([default_bool("enabled"), computed_text]),
        json!([default_bool("enabled"), stored_text("code"), extra_computed]),
    ] {
        let base = entity("Base", None, props, None);
        assert!(resolve(&child, vec![&base]).is_err());
    }

    let (base, _, _) = valid_base_and_child();
    let computed_local = entity(
        "Child",
        Some("Base"),
        json!([
            stored_text("code"),
            { "id": "local", "type": { "kind": "boolean" }, "computed": {} },
        ]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "code": { "type": text_ty(64) },
            "local": { "type": CoreType::Bool },
        })),
    );
    assert!(resolve(&computed_local, vec![&base]).is_err());
}

#[test]
fn rejects_missing_backing_storage_for_declared_fields() {
    let code = text_ty(64);
    let empty_base = entity("Base", None, json!([]), None);
    let unbacked_bool = entity(
        "Child",
        Some("Base"),
        json!([stored_bool("local")]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "local": { "type": CoreType::Bool },
        })),
    );
    assert!(resolve(&unbacked_bool, vec![&empty_base]).is_err());
    assert!(resolve(&unbacked_bool, vec![]).is_err());

    let (base, _, _) = valid_base_and_child();
    let unstored_refinement = entity(
        "Child",
        Some("Base"),
        json!([stored_bool("local")]),
        Some(json!({
            "enabled": { "type": CoreType::Bool },
            "code": { "type": code },
            "local": { "type": CoreType::Bool },
        })),
    );
    assert!(resolve(&unstored_refinement, vec![&base]).is_err());

    let empty_root = entity("Root", None, json!([]), None);
    let unbacked_parent = entity(
        "Parent",
        Some("Root"),
        json!([]),
        Some(json!({ "enabled": { "type": CoreType::Bool } })),
    );
    let child = entity(
        "Child",
        Some("Parent"),
        json!([]),
        Some(json!({ "enabled": { "type": CoreType::Bool } })),
    );
    assert!(resolve(&child, vec![&unbacked_parent, &empty_root]).is_err());

    let int_base = entity(
        "Base",
        None,
        json!([{
            "id": "order",
            "type": { "kind": "integer" },
            "constraints": { "nullable": true },
        }]),
        None,
    );
    let opt_int = CoreType::Option {
        inner: Box::new(CoreType::Int(IntRange { lo: -2, hi: 4 })),
    };
    let unstored_int_refinement = entity(
        "Child",
        Some("Base"),
        json!([]),
        Some(json!({ "order": { "type": opt_int } })),
    );
    assert!(resolve(&unstored_int_refinement, vec![&int_base]).is_err());
}

#[test]
fn rejects_incompatible_typed_and_stored_field_shapes() {
    let (base, child, _) = valid_base_and_child();
    let mut nullable_bool = stored_bool("enabled");
    nullable_bool["constraints"] = json!({"nullable":true});
    let mut invalid_bound = stored_bool("enabled");
    invalid_bound["constraints"] = json!({"min":"0"});
    for field in [nullable_bool, invalid_bound] {
        let changed = entity("Base", None, json!([field, stored_text("code")]), None);
        assert!(resolve(&child, vec![&changed]).is_err());
    }
    let opt_bool = CoreType::Option {
        inner: Box::new(CoreType::Bool),
    };
    for (stored, enabled, code) in [
        (
            json!([stored_text("code"), stored_bool("local")]),
            opt_bool,
            text_ty(64),
        ),
        (
            json!([stored_text("code"), stored_bool("local")]),
            CoreType::Bool,
            text_ty(u32::MAX),
        ),
        (
            json!([stored_text("code"), stored_text("local")]),
            CoreType::Bool,
            text_ty(64),
        ),
        (
            json!([
                stored_text("code"),
                stored_bool("local"),
                stored_bool("extra")
            ]),
            CoreType::Bool,
            text_ty(64),
        ),
    ] {
        let changed = entity(
            "Child",
            Some("Base"),
            stored,
            Some(json!({
                "enabled":{"type":enabled},"code":{"type":code},"local":{"type":CoreType::Bool}
            })),
        );
        assert!(resolve(&changed, vec![&base]).is_err());
    }
    let mut nullable_text = stored_text("code");
    nullable_text["constraints"] = json!({"nullable":true});
    let optional = CoreType::Option {
        inner: Box::new(text_ty(64)),
    };
    for (before, after, ty) in [
        (stored_text("code"), nullable_text.clone(), optional.clone()),
        (nullable_text.clone(), stored_text("code"), text_ty(64)),
        (nullable_text.clone(), nullable_text.clone(), text_ty(64)),
        (nullable_text, stored_text("code"), optional),
    ] {
        let parent = entity("Base", None, json!([before]), None);
        let row = entity(
            "Child",
            Some("Base"),
            json!([after]),
            Some(json!({"code":{"type":ty}})),
        );
        assert!(resolve(&row, vec![&parent]).is_err());
    }
    let numeric = |constraints: Value| json!({"id":"order","type":{"kind":"integer"},"constraints":constraints});
    let parent = entity(
        "Base",
        None,
        json!([numeric(json!({"nullable":true}))]),
        None,
    );
    let opt_int = CoreType::Option {
        inner: Box::new(CoreType::Int(IntRange { lo: -2, hi: 4 })),
    };
    let wider = numeric(json!({"nullable":true,"min":"-2","max":"5"}));
    let row = entity(
        "Child",
        Some("Base"),
        json!([wider]),
        Some(json!({"order":{"type":opt_int}})),
    );
    assert!(resolve(&row, vec![&parent]).is_err());
}

#[test]
fn matches_inherited_keys_and_untouched_links_in_declaration_order() {
    let (mut base, mut child, expected) = valid_base_and_child();
    let cardinality = json!({"from":"many","to":"one"});
    base["objectType"]["links"] =
        json!([{"id":"parent","target":"Base","cardinality":cardinality,"acyclic":true}]);
    base["objectType"]["identity"] = json!([{"name":"primary","properties":["code"]}]);
    child["objectType"]["identity"] = json!([{"name":"unique_1","properties":["code","local"]}]);
    let typed = &mut child["extensions"]["norn.v2/1.0.0"]["object"];
    typed["links"] = json!({"parent":{"target":"Base","cardinality":cardinality}});
    typed["unique"] = json!([["code"], ["code", "local"]]);
    assert_eq!(resolve(&child, vec![&base]), Ok(expected));
    for (key, value) in [
        ("unique", json!([["code", "local"], ["code"]])),
        ("unique", json!([["code"]])),
        ("links", json!({})),
        (
            "links",
            json!({"parent":{"target":"Other","cardinality":cardinality}}),
        ),
        (
            "links",
            json!({"parent":{"target":"Base","cardinality":{"from":"one","to":"one"}}}),
        ),
    ] {
        let mut changed = child.clone();
        changed["extensions"]["norn.v2/1.0.0"]["object"][key] = value;
        assert!(resolve(&changed, vec![&base]).is_err());
    }
    let mut required = base.clone();
    required["objectType"]["links"][0]["cardinality"]["required"] = json!(true);
    child["extensions"]["norn.v2/1.0.0"]["object"]["links"]["parent"]["cardinality"]["required"] =
        json!(true);
    assert!(resolve(&child, vec![&required]).is_err());
}

#[test]
fn accepts_repeated_exact_numeric_storage_without_erasing_parent_bounds() {
    let optional = CoreType::Option {
        inner: Box::new(CoreType::Int(IntRange { lo: -2, hi: 4 })),
    };
    let slot = json!({"order":{"type":optional}});
    let integer = |hi: &str| json!([{"id":"order","type":{"kind":"integer"},"constraints":{"nullable":true,"min":"-2","max":hi}}]);
    let root = entity(
        "Root",
        None,
        json!([{"id":"order","type":{"kind":"integer"},"constraints":{"nullable":true}}]),
        None,
    );
    let mid = entity("Parent", Some("Root"), integer("4"), Some(slot.clone()));
    let child = entity("Child", Some("Parent"), integer("4"), Some(slot.clone()));
    assert_eq!(
        resolve(&child, vec![&mid, &root]),
        Ok(Shape::from([("order".to_owned(), optional)]))
    );
    for changed in ["3", "5"] {
        let changed_parent = entity("Parent", Some("Root"), integer(changed), Some(slot.clone()));
        let changed_child = entity(
            "Child",
            Some("Parent"),
            integer(changed),
            Some(slot.clone()),
        );
        assert!(resolve(&child, vec![&changed_parent, &root]).is_err());
        assert!(resolve(&changed_child, vec![&mid, &root]).is_err());
    }
}

#[test]
fn matches_interface_sets_and_key_names_through_the_entire_lineage() {
    let (mut base, mut child, expected) = valid_base_and_child();
    base["objectType"]["implements"] = json!(["demo.Flag"]);
    assert!(resolve(&child, vec![&base]).is_err());
    for declared in [
        json!(["demo.Other"]),
        json!(["demo.Flag", "demo.Flag"]),
        json!(["demo.Flag", "demo.Other"]),
    ] {
        child["extensions"]["norn.v2/1.0.0"]["object"]["implements"] = declared;
        assert!(resolve(&child, vec![&base]).is_err());
    }
    child["extensions"]["norn.v2/1.0.0"]["object"]["implements"] = json!(["demo.Flag"]);
    assert_eq!(resolve(&child, vec![&base]), Ok(expected));
    base["objectType"]["identity"] = json!([{"name":"unique_1","properties":["code"]}]);
    child["objectType"]["identity"] = json!([{"name":"unique_1","properties":["local"]}]);
    child["extensions"]["norn.v2/1.0.0"]["object"]["unique"] = json!([["code"], ["local"]]);
    assert!(resolve(&child, vec![&base]).is_err());
}

#[test]
fn rejects_unsupported_ancestor_metadata() {
    let (base, child, _) = valid_base_and_child();
    for (key, value) in [
        ("links", json!([{ "id": "owner", "target": "Owner" }])),
        (
            "identity",
            json!([{ "name": "unique_0", "properties": ["enabled"] }]),
        ),
        ("lifecycles", json!([{ "property": "enabled" }])),
        ("namingSeries", json!({ "prefix": "B-" })),
        ("extra", json!(true)),
    ] {
        let mut mutated = base.clone();
        mutated["objectType"][key] = value;
        assert!(resolve(&child, vec![&mutated]).is_err());
    }

    let mut base_ext = base.clone();
    base_ext["extensions"] = json!({ "norn.v2/1.0.0": { "extra": true } });
    assert!(resolve(&child, vec![&base_ext]).is_err());

    for props in [
        json!([
            { "id": "enabled", "type": { "kind": "boolean" }, "extra": true },
            stored_text("code"),
        ]),
        json!([
            { "id": "enabled", "type": { "kind": "boolean" }, "default": "true" },
            stored_text("code"),
        ]),
        json!([
            default_bool("enabled"),
            { "id": "code", "type": { "kind": "text" }, "default": "abc" },
        ]),
    ] {
        let mutated = entity("Base", None, props, None);
        assert!(resolve(&child, vec![&mutated]).is_err());
    }

    let (root, parent, chain_child, _) = valid_chain();
    for (key, value) in [
        ("unique", json!([["mid"]])),
        (
            "lifecycle",
            json!({ "states": ["open"], "initial": "open" }),
        ),
        ("extra", json!(true)),
    ] {
        let mut mutated = parent.clone();
        mutated["extensions"]["norn.v2/1.0.0"]["object"][key] = value;
        assert!(resolve(&chain_child, vec![&mutated, &root]).is_err());
    }

    let mut parent_ext = parent.clone();
    parent_ext["extensions"]["norn.v2/1.0.0"]["extra"] = json!(true);
    assert!(resolve(&chain_child, vec![&parent_ext, &root]).is_err());

    let mut parent_prop = parent.clone();
    parent_prop["extensions"]["norn.v2/1.0.0"]["object"]["properties"]["mid"]["extra"] =
        json!(true);
    assert!(resolve(&chain_child, vec![&parent_prop, &root]).is_err());
}

#[test]
fn rejects_malformed_ancestors_and_storage() {
    let (base, child, _) = valid_base_and_child();
    for bad_ancestor in [
        json!({}),
        json!({ "objectType": "bad" }),
        entity(
            "Base",
            None,
            json!([
                default_bool("enabled"),
                stored_text("code"),
                { "type": { "kind": "boolean" } },
            ]),
            None,
        ),
        entity(
            "Base",
            None,
            json!([
                default_bool("enabled"),
                stored_text("code"),
                { "id": 1, "type": { "kind": "boolean" } },
            ]),
            None,
        ),
        entity(
            "Base",
            None,
            json!([
                default_bool("enabled"),
                default_bool("enabled"),
                stored_text("code")
            ]),
            None,
        ),
    ] {
        assert!(resolve(&child, vec![&bad_ancestor]).is_err());
    }

    for invalid in [Value::Null, json!({}), json!("unresolved")] {
        let mut bad_base = base.clone();
        bad_base["objectType"]["properties"] = invalid.clone();
        assert!(resolve(&child, vec![&bad_base]).is_err());

        let mut bad_child = child.clone();
        bad_child["objectType"]["properties"] = invalid;
        assert!(resolve(&bad_child, vec![&base]).is_err());
    }

    let (root, parent, chain_child, _) = valid_chain();
    for bad_props in [
        json!([]),
        Value::Null,
        json!({
            "enabled": { "type": { "kind": "unknown" } },
            "code": { "type": text_ty(64) },
            "mid": { "type": CoreType::Bool },
        }),
        json!({
            "enabled": {},
            "code": { "type": text_ty(64) },
            "mid": { "type": CoreType::Bool },
        }),
    ] {
        let mut bad_parent = parent.clone();
        bad_parent["extensions"]["norn.v2/1.0.0"]["object"]["properties"] = bad_props;
        assert!(resolve(&chain_child, vec![&bad_parent, &root]).is_err());
    }
}
