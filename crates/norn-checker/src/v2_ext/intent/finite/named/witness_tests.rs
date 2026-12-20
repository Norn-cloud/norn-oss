use std::collections::BTreeMap;

use norn_core::{Abs, Date, Dec, Value as Cell};
use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::ty::{CoreType, IntRange};
use serde_json::{Value, json};

use super::super::ancestry_tests::entity;
use super::super::{EXT, at, declared_fields};
use super::tests::{TestResult, decimal_ty, foundation_catalog, resolve, run_enrich, subject};
use super::{Row, Shape, accepts};

fn dec(mantissa: i128, scale: u8) -> TestResult<Dec> {
    Dec::new(mantissa, scale).ok_or_else(|| "invalid decimal".into())
}

fn date(year: u16, month: u8, day: u8) -> TestResult<Date> {
    Date::new(year, month, day).ok_or_else(|| "invalid date".into())
}

fn text(value: &str) -> Cell {
    Cell::Text(value.to_owned())
}

fn some(value: Cell) -> Cell {
    Cell::Some(Box::new(value))
}

fn row<'a>(entries: impl IntoIterator<Item = (&'a str, Cell)>) -> Row {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn with_field(base: &Row, key: &str, value: Cell) -> Row {
    let mut next = base.clone();
    next.insert(key.to_owned(), value);
    next
}

fn ref_field(id: &str, name: &str, constraints: Option<Value>) -> Value {
    let mut field = json!({ "id": id, "type": { "kind": "ref", "name": name } });
    if let Some(constraints) = constraints {
        field["constraints"] = constraints;
    }
    field
}

fn nullable_ref(id: &str, name: &str) -> Value {
    ref_field(id, name, Some(json!({ "nullable": true })))
}

fn extended_catalog() -> Vec<Value> {
    let mut catalog = foundation_catalog();
    catalog.extend([
        json!({ "name": "demo.flag", "type": { "kind": "boolean" } }),
        json!({ "name": "demo.count", "type": { "kind": "integer" }, "constraints": { "min": "1", "max": "10" } }),
        json!({ "name": "demo.day", "type": { "kind": "date" } }),
        json!({ "name": "demo.state", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "closed" }] } }),
        json!({ "name": "demo.uuid", "type": { "kind": "text", "format": "uuid" } }),
        json!({ "name": "demo.digits", "type": { "kind": "text" }, "constraints": { "minLength": 1, "maxLength": 4, "pattern": "^[0-9]+$" } }),
        json!({ "name": "demo.narrow_dec", "type": { "kind": "decimal", "scale": 2 }, "constraints": { "min": "2.00", "max": "5.00" } }),
    ]);
    catalog
}

#[test]
fn accepts_valid_named_rows_and_ignores_plain_fields() -> TestResult {
    let body = entity(
        "demo.Record",
        None,
        json!([
            { "id": "plain", "type": { "kind": "boolean" } },
            ref_field("code", "core.code", None),
            nullable_ref("unit", "ucum.unit_code"),
            ref_field("quantity", "core.quantity", Some(json!({ "min": "0.000000", "max": "100.000000" }))),
            ref_field("mass", "demo.weight", Some(json!({ "min": "0.00", "max": "10.00" }))),
            ref_field("flag", "demo.flag", None),
            ref_field("count", "demo.count", None),
            ref_field("day", "demo.day", None),
            ref_field("state", "demo.state", None),
            ref_field("uid", "demo.uuid", None),
        ]),
        None,
    );
    let effective = resolve(&[&body], &extended_catalog(), &[])?;
    let valid = row([
        ("code", text("item-1")),
        ("unit", some(text("kg"))),
        ("quantity", Cell::Dec(dec(1_250_000, 6)?)),
        ("mass", Cell::Dec(dec(500, 2)?)),
        ("flag", Cell::Bool(true)),
        ("count", Cell::Int(5)),
        ("day", Cell::Date(date(2026, 2, 28)?)),
        ("state", text("open")),
        ("uid", text("550e8400-e29b-41d4-a716-446655440000")),
    ]);
    assert!(accepts(&effective, &valid));
    assert!(accepts(&effective, &with_field(&valid, "unit", Cell::None)));

    let plain_only = entity(
        "demo.Plain",
        None,
        json!([{ "id": "flag", "type": { "kind": "boolean" } }]),
        None,
    );
    let plain_effective = resolve(&[&plain_only], &[], &[])?;
    assert!(accepts(&plain_effective, &Row::new()));
    Ok(())
}

#[test]
fn price_source_uses_the_resolved_required_currency_in_either_storage_order() -> TestResult {
    let price = decimal_ty(2, "0.01", "100.00", None);
    let mut stored = [
        json!({
            "id": "amount",
            "type": { "kind": "decimal", "scale": 2, "additivity": { "kind": "non_additive" },
                "currencySource": { "property": "currency" } },
            "constraints": { "min": "0.01", "max": "100.00" }
        }),
        ref_field("currency", "core.code", None),
    ];
    for _ in 0..2 {
        for ty in [CoreType::Currency, CoreType::Text { max_bytes: 3 }] {
            let body = entity(
                "demo.Amount",
                None,
                json!(stored),
                Some(json!({
                    "currency": { "named": "core.code", "type": ty },
                    "amount": { "type": price }
                })),
            );
            let effective = resolve(&[&body], &foundation_catalog(), &[])?;
            let info = subject("demo.Amount", &body, vec![]);
            let shape = declared_fields(
                &info,
                at(at(&body, EXT), "/object"),
                at(&body, "/objectType"),
                false,
                Some(&effective),
            );
            if ty == CoreType::Currency {
                assert_eq!(
                    shape?,
                    Shape::from([
                        ("currency".to_owned(), ty),
                        ("amount".to_owned(), price.clone())
                    ])
                );
            } else {
                assert!(shape.is_err());
            }
        }
        stored.reverse();
    }
    Ok(())
}

#[test]
fn rejects_invalid_named_values_inside_raw_bounds_while_preserving_enrich() -> TestResult {
    let code_ty = CoreType::Text { max_bytes: 36 };
    let unit_ty = CoreType::Option {
        inner: Box::new(CoreType::Text { max_bytes: 16 }),
    };
    let digits_ty = CoreType::Text { max_bytes: 4 };
    let amount_ty = decimal_ty(2, "0.00", "10.00", None);
    let count_ty = CoreType::Int(IntRange { lo: 0, hi: 20 });
    let body = entity(
        "demo.Sample",
        None,
        json!([
            ref_field("code", "core.code", None),
            nullable_ref("unit", "ucum.unit_code"),
            ref_field("digits", "demo.digits", None),
            ref_field(
                "amount",
                "demo.narrow_dec",
                Some(json!({ "min": "0.00", "max": "10.00" }))
            ),
            ref_field(
                "count",
                "demo.count",
                Some(json!({ "min": "0", "max": "20" }))
            ),
            ref_field("state", "demo.state", None),
            ref_field("uid", "demo.uuid", None),
        ]),
        Some(json!({
            "code": { "named": "core.code", "type": code_ty },
            "unit": { "named": "ucum.unit_code", "type": unit_ty },
            "digits": { "named": "demo.digits", "type": digits_ty },
            "amount": { "named": "demo.narrow_dec", "type": amount_ty },
            "count": { "named": "demo.count", "type": count_ty },
        })),
    );
    let effective = resolve(&[&body], &extended_catalog(), &[])?;
    let enriched = run_enrich("demo.Sample", &body, Vec::new(), &effective, Shape::new());
    assert_eq!(
        enriched,
        Shape::from([
            ("code".to_owned(), code_ty.clone()),
            ("unit".to_owned(), unit_ty.clone()),
            ("digits".to_owned(), digits_ty.clone()),
        ])
    );

    let valid = row([
        ("code", text("ok")),
        ("unit", some(text("g"))),
        ("digits", text("42")),
        ("amount", Cell::Dec(dec(350, 2)?)),
        ("count", Cell::Int(5)),
        ("state", text("closed")),
        ("uid", text("550e8400-e29b-41d4-a716-446655440000")),
    ]);
    assert!(accepts(&effective, &valid));

    for (field, ty, cell) in [
        ("code", &code_ty, text("")),
        ("unit", &unit_ty, some(text("a b"))),
        ("unit", &unit_ty, some(text(""))),
        ("digits", &digits_ty, text("ab")),
        ("amount", &amount_ty, Cell::Dec(dec(100, 2)?)),
        ("count", &count_ty, Cell::Int(0)),
    ] {
        assert!(Abs::of(ty)?.contains(&cell));
        assert!(!accepts(&effective, &with_field(&valid, field, cell)));
    }

    for (field, cell) in [
        ("digits", text("12345")),
        ("amount", Cell::Dec(dec(600, 2)?)),
        ("amount", Cell::Dec(dec(3505, 3)?)),
        ("count", Cell::Int(11)),
        ("state", text("pending")),
        ("uid", text("not-a-uuid")),
        ("code", Cell::None),
    ] {
        assert!(!accepts(&effective, &with_field(&valid, field, cell)));
    }
    Ok(())
}

#[test]
fn fails_closed_on_missing_duplicate_and_mismatched_cells() -> TestResult {
    let body = entity(
        "demo.Typed",
        None,
        json!([
            ref_field("code", "core.code", None),
            nullable_ref("unit", "ucum.unit_code"),
            ref_field("count", "demo.count", None),
            ref_field("amount", "demo.narrow_dec", None),
            ref_field("day", "demo.day", None),
        ]),
        None,
    );
    let effective = resolve(&[&body], &extended_catalog(), &[])?;
    let valid = row([
        ("code", text("ok")),
        ("unit", Cell::None),
        ("count", Cell::Int(2)),
        ("amount", Cell::Dec(dec(250, 2)?)),
        ("day", Cell::Date(date(2026, 1, 1)?)),
    ]);
    assert!(accepts(&effective, &valid));

    let mut missing = valid.clone();
    missing.remove("code");
    assert!(!accepts(&effective, &missing));

    for (field, cell) in [
        ("amount", Cell::Int(3)),
        ("count", Cell::Dec(dec(3, 0)?)),
        ("day", text("2026-01-01")),
        ("code", Cell::Date(date(2026, 1, 1)?)),
        ("code", some(text("ok"))),
        ("unit", text("g")),
        ("unit", some(Cell::None)),
        ("unit", some(some(text("g")))),
        ("code", Cell::Instant(0)),
        ("code", Cell::Duration(0)),
        ("code", Cell::List(Vec::new())),
        ("code", Cell::Record(BTreeMap::new())),
        ("code", Cell::Json("{}".to_owned())),
    ] {
        assert!(!accepts(&effective, &with_field(&valid, field, cell)));
    }

    let mut duplicate = effective;
    let code_prop = duplicate
        .properties
        .iter()
        .find(|p| p.id.as_str() == "code")
        .cloned()
        .ok_or("missing code property")?;
    duplicate.properties.push(code_prop);
    assert!(!accepts(&duplicate, &valid));
    Ok(())
}

#[test]
fn fails_closed_on_unsupported_and_computed_named_properties() -> TestResult {
    let unsupported_catalog = vec![
        json!({ "name": "core.code", "type": { "kind": "text" }, "constraints": { "minLength": 1 } }),
        json!({ "name": "demo.email", "type": { "kind": "text", "format": "email" } }),
        json!({ "name": "demo.bad_pat", "type": { "kind": "text" }, "constraints": { "pattern": "[" } }),
        json!({ "name": "demo.instant", "type": { "kind": "timestamp", "timezone": "utc" } }),
    ];
    for (prop_name, cell) in [
        ("missing.type", text("ok")),
        ("ext.opaque", text("ok")),
        ("demo.email", text("a@b.example")),
        ("demo.bad_pat", text("ok")),
        ("demo.instant", Cell::Instant(0)),
    ] {
        let non_null = entity(
            "demo.Unsupported",
            None,
            json!([ref_field("field", prop_name, None)]),
            None,
        );
        let eff = resolve(&[&non_null], &unsupported_catalog, &["ext.opaque"])?;
        assert!(!accepts(&eff, &row([("field", cell)])));

        let nullable = entity(
            "demo.UnsupportedNullable",
            None,
            json!([nullable_ref("field", prop_name)]),
            None,
        );
        let eff_null = resolve(&[&nullable], &unsupported_catalog, &["ext.opaque"])?;
        assert!(!accepts(&eff_null, &row([("field", Cell::None)])));
    }

    let computed = CoreProgram::direct_read("self", "src", CoreType::Text { max_bytes: 16 });
    let with_computed = entity(
        "demo.Computed",
        None,
        json!([
            ref_field("src", "core.code", None),
            { "id": "derived", "type": { "kind": "ref", "name": "core.code" }, "computed": computed },
        ]),
        None,
    );
    let eff_computed = resolve(&[&with_computed], &unsupported_catalog, &[])?;
    assert!(!accepts(
        &eff_computed,
        &row([("src", text("ok")), ("derived", text("ok"))]),
    ));
    Ok(())
}

#[test]
fn checks_inherited_named_properties_from_parent() -> TestResult {
    let parent = entity(
        "demo.Parent",
        None,
        json!([ref_field("unit", "ucum.unit_code", None)]),
        None,
    );
    let child = entity(
        "demo.Child",
        Some("demo.Parent"),
        json!([ref_field("digits", "demo.digits", None)]),
        None,
    );
    let effective = resolve(&[&child, &parent], &extended_catalog(), &[])?;
    let valid = row([("unit", text("kg")), ("digits", text("99"))]);
    assert!(accepts(&effective, &valid));
    assert!(!accepts(
        &effective,
        &with_field(&valid, "unit", text("k g"))
    ));
    assert!(!accepts(&effective, &row([("digits", text("99"))])));
    Ok(())
}
