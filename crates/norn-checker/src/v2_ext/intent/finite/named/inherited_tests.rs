use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::ty::{CoreType, DecimalTy, QuantityTy};
use norn_ir::{DecimalLiteral, DefaultValue, JsonValue, Rounding, UnitRef, UnitSystem};
use serde_json::{Value, json};

use super::super::ancestry_tests::entity;
use super::Shape;
use super::tests::{TestResult, decimal_ty, foundation_catalog, run_enrich};
use crate::entity_instance::{EffectiveObjectType, PropertyKind};

fn with_object_markings(
    mut body: Value,
    stored_markings: Option<Value>,
    typed_markings: Option<Value>,
) -> Value {
    if let Some(markings) = stored_markings
        && let Some(object_type) = body.get_mut("objectType").and_then(Value::as_object_mut)
    {
        object_type.insert("markings".to_owned(), markings);
    }
    if let Some(markings) = typed_markings
        && let Some(object) = body
            .get_mut("extensions")
            .and_then(|ext| ext.get_mut("norn.v2/1.0.0"))
            .and_then(|ext| ext.get_mut("object"))
            .and_then(Value::as_object_mut)
    {
        object.insert("markings".to_owned(), markings);
    }
    body
}

fn with_v2_field(mut body: Value, key: &str, value: Value) -> Value {
    if let Some(object) = body
        .get_mut("extensions")
        .and_then(|ext| ext.get_mut("norn.v2/1.0.0"))
        .and_then(|ext| ext.get_mut("object"))
        .and_then(Value::as_object_mut)
    {
        object.insert(key.to_owned(), value);
    }
    body
}

fn resolve(objects: &[&Value], catalog_json: &[Value]) -> TestResult<EffectiveObjectType> {
    super::tests::resolve(objects, catalog_json, &[])
}

fn mass_ty(lo: &str, hi: &str) -> CoreType {
    CoreType::Quantity(Box::new(QuantityTy {
        amount: DecimalTy {
            scale: 2,
            lo: DecimalLiteral(lo.to_owned()),
            hi: DecimalLiteral(hi.to_owned()),
            rounding: None,
        },
        unit: UnitRef {
            system: UnitSystem::Ucum,
            code: "g".to_owned(),
        },
    }))
}

#[test]
fn enriches_mirrored_typed_fields_from_v2_parent() -> TestResult {
    let resource_code = CoreType::Text { max_bytes: 36 };
    let local_code = CoreType::Text { max_bytes: 24 };
    let quantity = decimal_ty(6, "0.000000", "100.000000", None);
    let unit = CoreType::Option {
        inner: Box::new(CoreType::Text { max_bytes: 16 }),
    };
    let currency = CoreType::Option {
        inner: Box::new(CoreType::Currency),
    };
    let mass = mass_ty("0.00", "10.00");
    let parent = entity(
        "demo.Parent",
        None,
        json!([
            { "id": "plain", "type": { "kind": "boolean" } },
            { "id": "resource_code", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "quantity", "type": { "kind": "ref", "name": "core.quantity", "additivity": { "kind": "semi_additive" } }, "constraints": { "min": "0.000000", "max": "100.000000" } },
            { "id": "unit", "type": { "kind": "ref", "name": "ucum.unit_code" }, "constraints": { "nullable": true } },
            { "id": "currency", "type": { "kind": "ref", "name": "core.code" }, "constraints": { "nullable": true } },
            { "id": "mass", "type": { "kind": "ref", "name": "demo.weight" }, "constraints": { "min": "0.00", "max": "10.00" }, "markings": ["demo.secret"] },
        ]),
        Some(json!({
            "plain": { "type": CoreType::Bool },
            "resource_code": { "named": "core.code", "type": resource_code },
            "quantity": { "named": "core.quantity", "type": quantity },
            "unit": { "named": "ucum.unit_code", "type": unit },
            "currency": { "named": "core.code", "type": currency },
            "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
        })),
    );
    let child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([{ "id": "local_code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({
            "plain": { "type": CoreType::Bool },
            "resource_code": { "named": "core.code", "type": resource_code },
            "quantity": { "named": "core.quantity", "type": quantity },
            "unit": { "named": "ucum.unit_code", "type": unit },
            "currency": { "named": "core.code", "type": currency },
            "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
            "local_code": { "named": "core.code", "type": local_code },
        })),
    );
    let effective = resolve(&[&child, &parent], &foundation_catalog())?;
    let base = Shape::from([("plain".to_owned(), CoreType::Bool)]);
    let got = run_enrich("demo.Child", &child, vec![&parent], &effective, base);
    assert_eq!(
        got,
        Shape::from([
            ("plain".to_owned(), CoreType::Bool),
            ("resource_code".to_owned(), resource_code),
            ("quantity".to_owned(), quantity),
            ("unit".to_owned(), unit),
            ("currency".to_owned(), currency),
            ("mass".to_owned(), mass),
            ("local_code".to_owned(), local_code),
        ])
    );
    Ok(())
}

#[test]
fn enriches_mirrored_object_marked_field_from_v2_parent() -> TestResult {
    let mass = mass_ty("0.00", "10.00");
    let obj_marked_parent = with_object_markings(
        entity(
            "demo.Parent",
            None,
            json!([{ "id": "mass", "type": { "kind": "ref", "name": "demo.weight" }, "constraints": { "min": "0.00", "max": "10.00" } }]),
            Some(json!({ "mass": { "named": "demo.weight", "type": mass } })),
        ),
        Some(json!(["demo.secret"])),
        Some(json!(["demo.secret"])),
    );
    let mut obj_marked_child = with_object_markings(
        entity(
            "demo.Child",
            Some("demo.Parent"),
            json!([]),
            Some(json!({ "mass": { "named": "demo.weight", "type": mass } })),
        ),
        None,
        Some(json!(["demo.secret"])),
    );
    assert!(
        obj_marked_child
            .get_mut("objectType")
            .and_then(Value::as_object_mut)
            .and_then(|row| row.remove("properties"))
            .is_some()
    );
    let eff_marked = resolve(
        &[&obj_marked_child, &obj_marked_parent],
        &foundation_catalog(),
    )?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &obj_marked_child,
            vec![&obj_marked_parent],
            &eff_marked,
            Shape::new(),
        ),
        Shape::from([("mass".to_owned(), mass)])
    );
    Ok(())
}

#[test]
fn enriches_mirrored_typed_fields_from_transitive_ancestor() -> TestResult {
    let code = CoreType::Text { max_bytes: 36 };
    let mid_code = CoreType::Text { max_bytes: 20 };
    let local_code = CoreType::Text { max_bytes: 12 };
    let quantity = decimal_ty(6, "0.000000", "50.000000", None);
    let mass = mass_ty("0.00", "10.00");
    let grandparent = entity(
        "demo.Grandparent",
        None,
        json!([
            { "id": "resource_code", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "quantity", "type": { "kind": "ref", "name": "core.quantity" }, "constraints": { "min": "0.000000", "max": "50.000000" } },
            { "id": "mass", "type": { "kind": "ref", "name": "demo.weight" }, "constraints": { "min": "0.00", "max": "10.00" }, "markings": ["demo.secret"] },
        ]),
        Some(json!({
            "resource_code": { "named": "core.code", "type": code },
            "quantity": { "named": "core.quantity", "type": quantity },
            "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
        })),
    );
    let parent = entity(
        "demo.Parent",
        Some("demo.Grandparent"),
        json!([{ "id": "mid_code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({
            "resource_code": { "named": "core.code", "type": code },
            "quantity": { "named": "core.quantity", "type": quantity },
            "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
            "mid_code": { "named": "core.code", "type": mid_code },
        })),
    );
    let child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([{ "id": "local_code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({
            "resource_code": { "named": "core.code", "type": code },
            "quantity": { "named": "core.quantity", "type": quantity },
            "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
            "mid_code": { "named": "core.code", "type": mid_code },
            "local_code": { "named": "core.code", "type": local_code },
        })),
    );
    let catalog = foundation_catalog();
    let effective = resolve(&[&child, &parent, &grandparent], &catalog)?;
    let got = run_enrich(
        "demo.Child",
        &child,
        vec![&parent, &grandparent],
        &effective,
        Shape::new(),
    );
    assert_eq!(
        got,
        Shape::from([
            ("resource_code".to_owned(), code),
            ("quantity".to_owned(), quantity),
            ("mass".to_owned(), mass),
            ("mid_code".to_owned(), mid_code),
            ("local_code".to_owned(), local_code),
        ])
    );
    Ok(())
}

#[test]
fn enriches_mirrored_fields_from_v2_grandparent_through_legacy_parent() -> TestResult {
    let code = CoreType::Text { max_bytes: 36 };
    let local_code = CoreType::Text { max_bytes: 12 };
    let quantity = decimal_ty(6, "0.000000", "50.000000", None);
    let mass = mass_ty("0.00", "10.00");
    let grandparent = entity(
        "demo.Grandparent",
        None,
        json!([
            { "id": "resource_code", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "quantity", "type": { "kind": "ref", "name": "core.quantity" }, "constraints": { "min": "0.000000", "max": "50.000000" } },
            { "id": "mass", "type": { "kind": "ref", "name": "demo.weight" }, "constraints": { "min": "0.00", "max": "10.00" }, "markings": ["demo.secret"] },
        ]),
        Some(json!({
            "resource_code": { "named": "core.code", "type": code },
            "quantity": { "named": "core.quantity", "type": quantity },
            "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
        })),
    );
    let catalog = foundation_catalog();
    let legacy_mid = entity("demo.Parent", Some("demo.Grandparent"), json!([]), None);
    let child_over_legacy_mid = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([{ "id": "local_code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({
            "resource_code": { "named": "core.code", "type": code },
            "quantity": { "named": "core.quantity", "type": quantity },
            "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
            "local_code": { "named": "core.code", "type": local_code },
        })),
    );
    let eff_legacy_mid = resolve(
        &[&child_over_legacy_mid, &legacy_mid, &grandparent],
        &catalog,
    )?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child_over_legacy_mid,
            vec![&legacy_mid, &grandparent],
            &eff_legacy_mid,
            Shape::new(),
        ),
        Shape::from([
            ("resource_code".to_owned(), code),
            ("quantity".to_owned(), quantity),
            ("mass".to_owned(), mass),
            ("local_code".to_owned(), local_code),
        ])
    );
    Ok(())
}

#[test]
fn denies_widening_on_inherited_named_fields() -> TestResult {
    let mut catalog = foundation_catalog();
    catalog.extend([
        json!({ "name": "demo.short", "type": { "kind": "text" }, "constraints": { "minLength": 2, "maxLength": 8 } }),
        json!({ "name": "demo.rounded", "type": { "kind": "decimal", "scale": 6, "rounding": "half_even" } }),
    ]);
    let text16 = CoreType::Text { max_bytes: 16 };
    let text32 = CoreType::Text { max_bytes: 32 };
    let opt_text16 = CoreType::Option {
        inner: Box::new(text16.clone()),
    };
    let qty10 = decimal_ty(6, "0.000000", "10.000000", None);
    let qty20 = decimal_ty(6, "0.000000", "20.000000", None);
    let rounded = decimal_ty(6, "0.000000", "10.000000", Some(Rounding::HalfEven));
    let parent = entity(
        "demo.Parent",
        None,
        json!([
            { "id": "ok_code", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "code_wide", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "qty_wide", "type": { "kind": "ref", "name": "core.quantity" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
            { "id": "null_wide", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "over_catalog", "type": { "kind": "ref", "name": "demo.short" } },
            { "id": "rounded", "type": { "kind": "ref", "name": "demo.rounded" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
        ]),
        Some(json!({
            "ok_code": { "named": "core.code", "type": text16 },
            "code_wide": { "named": "core.code", "type": text16 },
            "qty_wide": { "named": "core.quantity", "type": qty10 },
            "null_wide": { "named": "core.code", "type": text16 },
            "over_catalog": { "named": "demo.short", "type": text16 },
            "rounded": { "named": "demo.rounded", "type": rounded },
        })),
    );
    let child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([]),
        Some(json!({
            "ok_code": { "named": "core.code", "type": text16 },
            "code_wide": { "named": "core.code", "type": text32 },
            "qty_wide": { "named": "core.quantity", "type": qty20 },
            "null_wide": { "named": "core.code", "type": opt_text16 },
            "over_catalog": { "named": "demo.short", "type": text16 },
            "rounded": { "named": "demo.rounded", "type": rounded },
        })),
    );
    let effective = resolve(&[&child, &parent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child,
            vec![&parent],
            &effective,
            Shape::new()
        ),
        Shape::from([("ok_code".to_owned(), text16)])
    );
    Ok(())
}

#[test]
fn denies_incompatible_assignments_and_markings_on_inherited_fields() -> TestResult {
    let catalog = foundation_catalog();
    let text16 = CoreType::Text { max_bytes: 16 };
    let text8 = CoreType::Text { max_bytes: 8 };
    let mass = mass_ty("0.00", "10.00");
    let parent = entity(
        "demo.Parent",
        None,
        json!([
            { "id": "narrowed", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "wrong_kind", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "wrong_ref", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "parent_unmarked", "type": { "kind": "ref", "name": "demo.weight" }, "constraints": { "min": "0.00", "max": "10.00" } },
            { "id": "child_unmarked", "type": { "kind": "ref", "name": "demo.weight" }, "constraints": { "min": "0.00", "max": "10.00" }, "markings": ["demo.secret"] },
            { "id": "child_extra_marking", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "parent_v2_marking_dropped", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "ancestor_extra_key", "type": { "kind": "ref", "name": "core.code" } },
        ]),
        Some(json!({
            "narrowed": { "named": "core.code", "type": text16 },
            "wrong_kind": { "named": "core.code", "type": text16 },
            "wrong_ref": { "named": "core.code", "type": text16 },
            "parent_unmarked": { "named": "demo.weight", "type": mass },
            "child_unmarked": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
            "child_extra_marking": { "named": "core.code", "type": text16 },
            "parent_v2_marking_dropped": { "named": "core.code", "type": text16, "markings": ["demo.extra"] },
            "ancestor_extra_key": { "named": "core.code", "type": text16, "extra": true },
        })),
    );
    let child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([]),
        Some(json!({
            "narrowed": { "named": "core.code", "type": text8 },
            "wrong_kind": { "named": "core.code", "type": CoreType::Currency },
            "wrong_ref": { "named": "ucum.unit_code", "type": text16 },
            "parent_unmarked": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
            "child_unmarked": { "named": "demo.weight", "type": mass },
            "child_extra_marking": { "named": "core.code", "type": text16, "markings": ["demo.secret"] },
            "parent_v2_marking_dropped": { "named": "core.code", "type": text16 },
            "ancestor_extra_key": { "named": "core.code", "type": text16 },
        })),
    );
    let effective = resolve(&[&child, &parent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child,
            vec![&parent],
            &effective,
            Shape::new()
        ),
        Shape::new()
    );
    Ok(())
}

#[test]
fn denies_disagreeing_mid_ancestor_identity_and_stray_typed_root() -> TestResult {
    let catalog = foundation_catalog();
    let text16 = CoreType::Text { max_bytes: 16 };
    let mass = mass_ty("0.00", "10.00");
    let grandparent = entity(
        "demo.Grandparent",
        None,
        json!([
            { "id": "code", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "mass", "type": { "kind": "ref", "name": "demo.weight" }, "constraints": { "min": "0.00", "max": "10.00" }, "markings": ["demo.secret"] },
        ]),
        Some(json!({
            "code": { "named": "core.code", "type": text16 },
            "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
        })),
    );
    let bad_mid = entity(
        "demo.Parent",
        Some("demo.Grandparent"),
        json!([]),
        Some(json!({
            "code": { "named": "core.code", "type": CoreType::Text { max_bytes: 32 } },
            "mass": { "named": "demo.weight", "type": mass },
        })),
    );
    let child_3 = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([]),
        Some(json!({
            "code": { "named": "core.code", "type": text16 },
            "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
        })),
    );
    let eff_3 = resolve(&[&child_3, &bad_mid, &grandparent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child_3,
            vec![&bad_mid, &grandparent],
            &eff_3,
            Shape::new(),
        ),
        Shape::new()
    );
    Ok(())
}

#[test]
fn denies_mismatched_ancestor_identity_and_stray_typed_root() -> TestResult {
    let catalog = foundation_catalog();
    let text16 = CoreType::Text { max_bytes: 16 };
    let good_parent = entity(
        "demo.Parent",
        None,
        json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let wrong_name_parent = with_v2_field(good_parent.clone(), "name", json!("demo.Other"));
    let wrong_ext_parent = with_v2_field(good_parent, "extends", json!("demo.Ghost"));
    let simple_child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let eff_bad_name = resolve(&[&simple_child, &wrong_name_parent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &simple_child,
            vec![&wrong_name_parent],
            &eff_bad_name,
            Shape::new(),
        ),
        Shape::new()
    );
    let eff_bad_ext = resolve(&[&simple_child, &wrong_ext_parent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &simple_child,
            vec![&wrong_ext_parent],
            &eff_bad_ext,
            Shape::new(),
        ),
        Shape::new()
    );

    let stray_root = entity(
        "demo.Grandparent",
        None,
        json!([]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let defining_mid = entity(
        "demo.Parent",
        Some("demo.Grandparent"),
        json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let eff_stray = resolve(&[&simple_child, &defining_mid, &stray_root], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &simple_child,
            vec![&defining_mid, &stray_root],
            &eff_stray,
            Shape::new(),
        ),
        Shape::new()
    );
    Ok(())
}

#[test]
fn denies_refinements_and_duplicates_in_ancestry() -> TestResult {
    let catalog = foundation_catalog();
    let text16 = CoreType::Text { max_bytes: 16 };
    let grandparent = entity(
        "demo.Grandparent",
        None,
        json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let refined_parent = entity(
        "demo.Parent",
        Some("demo.Grandparent"),
        json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([{ "id": "local", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({
            "code": { "named": "core.code", "type": text16 },
            "local": { "named": "core.code", "type": text16 },
        })),
    );
    let eff_refined_ancestor = resolve(&[&child, &refined_parent, &grandparent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child,
            vec![&refined_parent, &grandparent],
            &eff_refined_ancestor,
            Shape::new(),
        ),
        Shape::from([("local".to_owned(), text16.clone())])
    );

    let pass_mid = entity(
        "demo.Parent",
        Some("demo.Grandparent"),
        json!([]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let refined_child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([
            { "id": "code", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "local", "type": { "kind": "ref", "name": "core.code" } },
        ]),
        Some(json!({
            "code": { "named": "core.code", "type": text16 },
            "local": { "named": "core.code", "type": text16 },
        })),
    );
    let eff_refined_child = resolve(&[&refined_child, &pass_mid, &grandparent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &refined_child,
            vec![&pass_mid, &grandparent],
            &eff_refined_child,
            Shape::new(),
        ),
        Shape::from([("local".to_owned(), text16)])
    );
    Ok(())
}

#[test]
fn denies_duplicate_ancestor_and_effective_properties() -> TestResult {
    let catalog = foundation_catalog();
    let text16 = CoreType::Text { max_bytes: 16 };
    let dup_parent = entity(
        "demo.Parent",
        None,
        json!([
            { "id": "code", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "code", "type": { "kind": "ref", "name": "core.code" } },
        ]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let plain_child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let eff_dup_parent = resolve(&[&plain_child, &dup_parent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &plain_child,
            vec![&dup_parent],
            &eff_dup_parent,
            Shape::new(),
        ),
        Shape::new()
    );

    let single_parent = entity(
        "demo.Parent",
        None,
        json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let mut dup_eff = resolve(&[&plain_child, &single_parent], &catalog)?;
    if let Some(prop) = dup_eff
        .properties
        .iter()
        .find(|p| p.id.as_str() == "code")
        .cloned()
    {
        dup_eff.properties.push(prop);
    }
    assert_eq!(
        run_enrich(
            "demo.Child",
            &plain_child,
            vec![&single_parent],
            &dup_eff,
            Shape::new(),
        ),
        Shape::new()
    );
    Ok(())
}

#[test]
fn denies_missing_defining_metadata() -> TestResult {
    let catalog = foundation_catalog();
    let text16 = CoreType::Text { max_bytes: 16 };
    let child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([{ "id": "local", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({
            "code": { "named": "core.code", "type": text16 },
            "local": { "named": "core.code", "type": text16 },
        })),
    );
    let legacy_parent = entity(
        "demo.Parent",
        None,
        json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]),
        None,
    );
    let eff_legacy = resolve(&[&child, &legacy_parent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child,
            vec![&legacy_parent],
            &eff_legacy,
            Shape::new(),
        ),
        Shape::from([("local".to_owned(), text16.clone())])
    );

    let v2_omitting_parent = entity(
        "demo.Parent",
        None,
        json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]),
        Some(json!({})),
    );
    let eff_omitting = resolve(&[&child, &v2_omitting_parent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child,
            vec![&v2_omitting_parent],
            &eff_omitting,
            Shape::new(),
        ),
        Shape::from([("local".to_owned(), text16.clone())])
    );

    let legacy_root = entity(
        "demo.Grandparent",
        None,
        json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]),
        None,
    );
    let v2_mid = entity(
        "demo.Parent",
        Some("demo.Grandparent"),
        json!([]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let eff_legacy_root = resolve(&[&child, &v2_mid, &legacy_root], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child,
            vec![&v2_mid, &legacy_root],
            &eff_legacy_root,
            Shape::new(),
        ),
        Shape::from([("local".to_owned(), text16.clone())])
    );

    let v2_only_parent = entity(
        "demo.Parent",
        None,
        json!([]),
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let eff_v2_only = resolve(&[&child, &v2_only_parent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child,
            vec![&v2_only_parent],
            &eff_v2_only,
            Shape::new(),
        ),
        Shape::from([("local".to_owned(), text16)])
    );
    Ok(())
}

#[test]
fn denies_inherited_defaults_computed_and_dynamic_quantity_sources() -> TestResult {
    let mut catalog = foundation_catalog();
    catalog.extend([
        json!({ "name": "demo.dyn_qty", "type": { "kind": "decimal", "scale": 6, "unitSource": ["unit_code"] } }),
        json!({ "name": "demo.rate", "type": { "kind": "decimal", "scale": 6, "perUnit": { "system": "ucum", "code": "g" } } }),
        json!({ "name": "demo.money", "type": { "kind": "decimal", "scale": 6, "currencySource": { "property": "ccy" } } }),
    ]);
    let text16 = CoreType::Text { max_bytes: 16 };
    let qty = decimal_ty(6, "0.000000", "10.000000", None);
    let computed = CoreProgram::direct_read("self", "unit_code", text16.clone());
    let typed = json!({
        "unit_code": { "named": "ucum.unit_code", "type": text16 },
        "ccy": { "named": "core.code", "type": CoreType::Currency },
        "stored_default": { "named": "core.code", "type": text16 },
        "eff_default": { "named": "core.code", "type": text16 },
        "computed_field": { "named": "core.code", "type": text16 },
        "protected_field": { "named": "core.code", "type": text16 },
        "ref_unit_source": { "named": "core.quantity", "type": qty },
        "catalog_unit_source": { "named": "demo.dyn_qty", "type": qty },
        "catalog_per_unit": { "named": "demo.rate", "type": qty },
        "catalog_currency_source": { "named": "demo.money", "type": qty },
    });
    let parent = entity(
        "demo.Parent",
        None,
        json!([
            { "id": "unit_code", "type": { "kind": "ref", "name": "ucum.unit_code" } },
            { "id": "ccy", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "stored_default", "type": { "kind": "ref", "name": "core.code" }, "default": "x" },
            { "id": "eff_default", "type": { "kind": "ref", "name": "core.code" } },
            { "id": "computed_field", "type": { "kind": "ref", "name": "core.code" }, "computed": computed },
            { "id": "protected_field", "type": { "kind": "ref", "name": "core.code" }, "protected": true },
            { "id": "ref_unit_source", "type": { "kind": "ref", "name": "core.quantity", "unitSource": ["unit_code"] }, "constraints": { "min": "0.000000", "max": "10.000000" } },
            { "id": "catalog_unit_source", "type": { "kind": "ref", "name": "demo.dyn_qty" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
            { "id": "catalog_per_unit", "type": { "kind": "ref", "name": "demo.rate" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
            { "id": "catalog_currency_source", "type": { "kind": "ref", "name": "demo.money" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
        ]),
        Some(typed.clone()),
    );
    let child = entity("demo.Child", Some("demo.Parent"), json!([]), Some(typed));
    let mut effective = resolve(&[&child, &parent], &catalog)?;
    if let Some(prop) = effective
        .properties
        .iter_mut()
        .find(|p| p.id.as_str() == "eff_default")
    {
        prop.property_kind = PropertyKind::Stored {
            default: Some(DefaultValue(JsonValue::String("x".to_owned()))),
        };
    }
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child,
            vec![&parent],
            &effective,
            Shape::new()
        ),
        Shape::from([
            ("unit_code".to_owned(), text16),
            ("ccy".to_owned(), CoreType::Currency),
        ])
    );
    Ok(())
}

#[test]
fn enriches_redeclared_named_field_from_legacy_parent() -> TestResult {
    let catalog = foundation_catalog();
    let text16 = CoreType::Text { max_bytes: 16 };
    let stored = json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]);
    let parent = entity("demo.Parent", None, stored.clone(), None);
    let child = entity(
        "demo.Child",
        Some("demo.Parent"),
        stored,
        Some(json!({ "code": { "named": "core.code", "type": text16 } })),
    );
    let effective = resolve(&[&child, &parent], &catalog)?;
    assert_eq!(
        run_enrich(
            "demo.Child",
            &child,
            vec![&parent],
            &effective,
            Shape::new()
        ),
        Shape::from([("code".to_owned(), text16)])
    );
    Ok(())
}

#[test]
fn denies_invalid_redeclared_named_field_from_legacy_parent() -> TestResult {
    let catalog = foundation_catalog();
    let text16 = CoreType::Text { max_bytes: 16 };
    let opt_text16 = CoreType::Option {
        inner: Box::new(text16.clone()),
    };
    let stored = json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" } }]);
    let typed = json!({ "code": { "named": "core.code", "type": text16 } });
    let parent_of = |s, t| entity("demo.Parent", None, s, t);
    let child_of = |s, t| entity("demo.Child", Some("demo.Parent"), s, Some(t));
    let legacy = parent_of(stored.clone(), None);
    let base_child = child_of(stored.clone(), typed.clone());
    let default_stored =
        json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" }, "default": "x" }]);
    let constrained_stored = json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" }, "constraints": { "nullable": true } }]);
    let marked_stored = json!([{ "id": "code", "type": { "kind": "ref", "name": "core.code" }, "markings": ["demo.secret"] }]);
    let effective = resolve(&[&base_child, &legacy], &catalog)?;
    let ext_parent =
        json!({ "objectType": legacy.get("objectType"), "extensions": { "demo.ext/1.0.0": {} } });
    let cases = [
        (
            legacy.clone(),
            child_of(
                stored.clone(),
                json!({ "code": { "named": "ucum.unit_code", "type": text16 } }),
            ),
        ),
        (
            legacy.clone(),
            child_of(
                stored.clone(),
                json!({ "code": { "named": "core.code", "type": CoreType::Text { max_bytes: 141 } } }),
            ),
        ),
        (
            legacy.clone(),
            child_of(
                json!([{ "id": "code", "type": { "kind": "ref", "name": "ucum.unit_code" } }]),
                json!({ "code": { "named": "ucum.unit_code", "type": text16 } }),
            ),
        ),
        (
            parent_of(default_stored.clone(), None),
            child_of(default_stored.clone(), typed.clone()),
        ),
        (parent_of(default_stored, None), base_child.clone()),
        (
            parent_of(constrained_stored.clone(), None),
            child_of(
                constrained_stored,
                json!({ "code": { "named": "core.code", "type": opt_text16 } }),
            ),
        ),
        (
            legacy.clone(),
            child_of(
                stored.clone(),
                json!({ "code": { "named": "core.code", "type": text16, "extra": true } }),
            ),
        ),
        (
            parent_of(marked_stored.clone(), None),
            child_of(
                marked_stored,
                json!({ "code": { "named": "core.code", "type": text16, "markings": ["demo.secret"] } }),
            ),
        ),
        (
            with_object_markings(legacy, Some(json!(["demo.secret"])), None),
            with_object_markings(base_child.clone(), None, Some(json!(["demo.secret"]))),
        ),
        (ext_parent, base_child.clone()),
        (parent_of(stored.clone(), Some(typed)), base_child.clone()),
        (parent_of(stored, Some(json!({}))), base_child),
    ];
    for (parent, child) in cases {
        assert_eq!(
            run_enrich(
                "demo.Child",
                &child,
                vec![&parent],
                &effective,
                Shape::new()
            ),
            Shape::new(),
            "{child} against {parent}"
        );
    }
    Ok(())
}
