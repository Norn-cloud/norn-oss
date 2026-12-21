use norn_ir::v2::ty::CoreType;
use norn_ir::{Property, PropertyAdditivity, PropertyType};
use serde_json::Value;

use super::{Shape, limited, matches_stored};

pub(super) fn money_matches(field: &Value, ty: &CoreType, fields: &Shape) -> bool {
    if !matches!(ty, CoreType::Decimal(_))
        || limited(field, &["id", "type", "constraints"]).is_err()
        || !matches_stored(field, ty, true)
        || field.pointer("/type/additivity").is_none_or(|value| {
            limited(value, &["kind"]).is_err() || !value.get("kind").is_some_and(Value::is_string)
        })
        || field
            .pointer("/type/currencySource")
            .is_none_or(|value| limited(value, &["property", "links"]).is_err())
    {
        return false;
    }
    let Ok(property) = serde_json::from_value::<Property>(field.clone()) else {
        return false;
    };
    let PropertyType::Decimal {
        additivity:
            PropertyAdditivity::Additive {}
            | PropertyAdditivity::SemiAdditive {}
            | PropertyAdditivity::NonAdditive {},
        currency_source: Some(source),
        unit: None,
        per_unit: None,
        unit_source,
        ..
    } = property.property_type
    else {
        return false;
    };
    !property.id.as_str().is_empty()
        && !source.property.as_str().is_empty()
        && unit_source.is_empty()
        && source.links.is_empty()
        && source.property != property.id
        && fields
            .get(property.id.as_str())
            .is_none_or(|declared| declared == ty)
        && fields
            .get(source.property.as_str())
            .is_some_and(|currency| {
                currency == &CoreType::Currency
                    || matches!(currency,
                        CoreType::Enum { values } if !values.is_empty()
                            && values.iter().all(|code| norn_ir::is_currency_code(code))
                    )
            })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
    use norn_ir::{DecimalLiteral, Rounding, UnitRef, UnitSystem};
    use serde_json::{Value, json};

    use super::{Shape, matches_stored, money_matches};

    fn price_ty(scale: u8, lo: &str, hi: &str, rounding: Option<Rounding>) -> CoreType {
        CoreType::Decimal(Box::new(DecimalTy {
            scale,
            lo: DecimalLiteral(lo.to_owned()),
            hi: DecimalLiteral(hi.to_owned()),
            rounding,
        }))
    }

    fn money_field(id: &str, currency_source: &Value, additivity: &str) -> Value {
        json!({
            "id": id,
            "type": {
                "kind": "decimal",
                "scale": 2,
                "currencySource": currency_source,
                "additivity": { "kind": additivity }
            },
            "constraints": {
                "min": "0.01",
                "max": "100000.00"
            }
        })
    }

    fn price_field(id: &str, currency_source: &Value) -> Value {
        money_field(id, currency_source, "non_additive")
    }

    fn monied_shape(price: &CoreType) -> Shape {
        Shape::from([
            ("currency".to_owned(), CoreType::Currency),
            ("unit_price".to_owned(), price.clone()),
        ])
    }

    #[test]
    fn private_price_keeps_exact_currency_source_and_label_requirements() {
        let ty = price_ty(2, "0.01", "100000.00", None);
        let shape = monied_shape(&ty);
        let mut stored = price_field("unit_price", &json!({"links": [], "property":"currency"}));
        let prop = json!({"markings":["catalog.restricted"]});
        let matches = |field: &Value, decl: &Value| {
            super::super::blind::money_matches(field, decl, &ty, &shape)
        };
        assert!(!matches(&stored, &prop));
        stored["markings"] = json!(["catalog.restricted"]);
        assert!(matches(&stored, &prop));
        assert!(!matches(&stored, &json!({"markings":["catalog.other"]})));
        let mut malformed = stored.clone();
        malformed["type"]["currencySource"]["links"] = json!(["other"]);
        assert!(!matches(&malformed, &prop));
        stored["type"]["currencySource"]["property"] = json!("unknown");
        assert!(!matches(&stored, &prop));
    }

    #[test]
    fn accepts_compiler_and_canonical_same_record_non_additive_prices() {
        let ty = price_ty(2, "0.01", "100000.00", None);
        let fields = monied_shape(&ty);
        let compiler_field = price_field(
            "unit_price",
            &json!({ "links": [], "property": "currency" }),
        );
        assert!(!matches_stored(&compiler_field, &ty, false));
        assert!(money_matches(&compiler_field, &ty, &fields));

        let canonical_field = price_field("unit_price", &json!({ "property": "currency" }));
        assert!(!matches_stored(&canonical_field, &ty, false));
        assert!(money_matches(&canonical_field, &ty, &fields));

        let minimal_fields = Shape::from([("currency".to_owned(), CoreType::Currency)]);
        assert!(money_matches(&compiler_field, &ty, &minimal_fields));

        let multi_currency = Shape::from([
            ("currency".to_owned(), CoreType::Currency),
            ("settlement_currency".to_owned(), CoreType::Currency),
            ("list_price".to_owned(), ty.clone()),
        ]);
        let selected = price_field(
            "list_price",
            &json!({ "links": [], "property": "settlement_currency" }),
        );
        assert!(money_matches(&selected, &ty, &multi_currency));

        let rounded_ty = price_ty(4, "0.0000", "9999.9999", Some(Rounding::HalfEven));
        let rounded_field = json!({
            "id": "unit_price",
            "type": {
                "kind": "decimal",
                "scale": 4,
                "rounding": "half_even",
                "currencySource": { "links": [], "property": "currency" },
                "additivity": { "kind": "non_additive" }
            },
            "constraints": {
                "min": "0.0000",
                "max": "9999.9999"
            }
        });
        assert!(money_matches(
            &rounded_field,
            &rounded_ty,
            &monied_shape(&rounded_ty)
        ));
    }

    #[test]
    fn accepts_same_record_additive_and_semi_additive_money() {
        let ty = price_ty(2, "0.01", "100000.00", None);
        let fields = monied_shape(&ty);
        let minimal_fields = Shape::from([("currency".to_owned(), CoreType::Currency)]);
        let multi_currency = Shape::from([
            ("currency".to_owned(), CoreType::Currency),
            ("settlement_currency".to_owned(), CoreType::Currency),
            ("ledger_amount".to_owned(), ty.clone()),
        ]);
        let rounded_ty = price_ty(4, "0.0000", "9999.9999", Some(Rounding::HalfEven));
        let signed_ty = price_ty(2, "-1000.00", "1000.00", None);
        let signed_fields = Shape::from([
            ("currency".to_owned(), CoreType::Currency),
            ("balance".to_owned(), signed_ty.clone()),
        ]);
        let unsigned_ty = price_ty(2, "0.00", "1000.00", None);
        let unsigned_fields = Shape::from([
            ("currency".to_owned(), CoreType::Currency),
            ("balance".to_owned(), unsigned_ty.clone()),
        ]);

        for additivity in ["additive", "semi_additive"] {
            let compiler_field = money_field(
                "unit_price",
                &json!({ "links": [], "property": "currency" }),
                additivity,
            );
            assert!(!matches_stored(&compiler_field, &ty, false));
            assert!(money_matches(&compiler_field, &ty, &fields));
            assert!(money_matches(&compiler_field, &ty, &minimal_fields));

            let canonical_field =
                money_field("unit_price", &json!({ "property": "currency" }), additivity);
            assert!(!matches_stored(&canonical_field, &ty, false));
            assert!(money_matches(&canonical_field, &ty, &fields));

            let selected = money_field(
                "ledger_amount",
                &json!({ "links": [], "property": "settlement_currency" }),
                additivity,
            );
            assert!(money_matches(&selected, &ty, &multi_currency));

            let rounded_field = json!({
                "id": "unit_price",
                "type": {
                    "kind": "decimal",
                    "scale": 4,
                    "rounding": "half_even",
                    "currencySource": { "links": [], "property": "currency" },
                    "additivity": { "kind": additivity }
                },
                "constraints": {
                    "min": "0.0000",
                    "max": "9999.9999"
                }
            });
            assert!(money_matches(
                &rounded_field,
                &rounded_ty,
                &monied_shape(&rounded_ty)
            ));

            let signed_field = json!({
                "id": "balance",
                "type": {
                    "kind": "decimal",
                    "scale": 2,
                    "currencySource": { "property": "currency" },
                    "additivity": { "kind": additivity }
                },
                "constraints": {
                    "min": "-1000.00",
                    "max": "1000.00"
                }
            });
            assert!(money_matches(&signed_field, &signed_ty, &signed_fields));
            assert!(!money_matches(
                &signed_field,
                &unsigned_ty,
                &unsigned_fields
            ));
        }
    }

    #[test]
    fn rejects_plain_missing_wrong_additivity_and_multi_hop_sources() {
        let ty = price_ty(2, "0.01", "100000.00", None);
        let fields = monied_shape(&ty);

        let plain_decimal = json!({
            "id": "unit_price",
            "type": { "kind": "decimal", "scale": 2 },
            "constraints": { "min": "0.01", "max": "100000.00" }
        });
        assert!(matches_stored(&plain_decimal, &ty, false));
        assert!(!money_matches(&plain_decimal, &ty, &fields));

        for additivity in ["additive", "semi_additive", "non_additive"] {
            let only_additivity = json!({
                "id": "unit_price",
                "type": {
                    "kind": "decimal",
                    "scale": 2,
                    "additivity": { "kind": additivity }
                },
                "constraints": { "min": "0.01", "max": "100000.00" }
            });
            assert!(matches_stored(&only_additivity, &ty, true));
            assert!(!money_matches(&only_additivity, &ty, &fields));
        }

        let only_currency = json!({
            "id": "unit_price",
            "type": {
                "kind": "decimal",
                "scale": 2,
                "currencySource": { "links": [], "property": "currency" }
            },
            "constraints": { "min": "0.01", "max": "100000.00" }
        });
        assert!(matches_stored(&only_currency, &ty, true));
        assert!(!money_matches(&only_currency, &ty, &fields));

        for additivity in [
            json!({ "kind": "undeclared" }),
            json!({ "kind": "ratio", "numerator": "net", "denominator": "qty" }),
            json!({ "kind": "ratio" }),
            json!({ "kind": "additive", "extra": true }),
            json!({ "kind": "semi_additive", "extra": true }),
            json!({ "kind": "semi_additive", "dimension": "as_of" }),
            json!({ "kind": "non_additive", "extra": true }),
            json!({ "kind": "semiAdditive" }),
            json!({ "kind": "semi-additive" }),
            json!({ "kind": "nonAdditive" }),
            json!({ "kind": "Additive" }),
            json!({ "kind": "average" }),
            json!({ "kind": "" }),
            json!({ "kind": 0 }),
            json!({ "kind": 1 }),
            json!({ "kind": 2 }),
            json!({ "kind": 3 }),
            json!({ "kind": true }),
            json!({ "kind": ["additive"] }),
            json!({}),
            json!("additive"),
            json!("semi_additive"),
            json!("non_additive"),
            Value::Null,
        ] {
            let mut field = price_field(
                "unit_price",
                &json!({ "links": [], "property": "currency" }),
            );
            field["type"]["additivity"] = additivity;
            assert!(!money_matches(&field, &ty, &fields), "{field}");
        }

        for additivity in ["additive", "semi_additive", "non_additive"] {
            for source in [
                json!({ "links": ["category"], "property": "currency" }),
                json!({ "links": ["order", "account"], "property": "currency" }),
                json!({ "links": [""], "property": "currency" }),
                json!({ "links": [], "property": "currency", "extra": true }),
                json!({ "links": null, "property": "currency" }),
                json!({ "links": "category", "property": "currency" }),
                json!({ "links": [1], "property": "currency" }),
                json!({ "links": [], "property": "" }),
                json!({ "links": [], "property": 1 }),
                json!("currency"),
                Value::Null,
            ] {
                let field = money_field("unit_price", &source, additivity);
                assert!(!money_matches(&field, &ty, &fields));
            }
        }
    }

    #[test]
    fn rejects_marked_surplus_and_malformed_stored_fields() {
        let ty = price_ty(2, "0.01", "100000.00", None);
        let fields = monied_shape(&ty);
        let valid = price_field(
            "unit_price",
            &json!({ "links": [], "property": "currency" }),
        );

        for (key, value) in [
            ("markings", json!(["catalog.restricted"])),
            ("markings", json!([])),
            ("default", json!("1.00")),
            ("computed", json!({})),
            ("origin", json!("caller")),
            ("protected", json!(false)),
            ("immutableAfterCreate", json!(false)),
            ("description", json!("unit price")),
            ("currencyField", json!("currency")),
            ("semanticUnit", json!("USD")),
            ("extra", json!(true)),
        ] {
            let mut field = valid.clone();
            field[key] = value;
            assert!(!money_matches(&field, &ty, &fields), "field.{key}");
        }

        for (key, value) in [
            ("unit", json!({ "system": "ucum", "code": "1" })),
            ("perUnit", json!({ "system": "ucum", "code": "kg" })),
            ("unitSource", json!([])),
            ("unitSource", json!(["unit_code"])),
            ("rounding", json!("refuse")),
            ("rounding", json!("half_even")),
            ("extra", json!(true)),
        ] {
            let mut field = valid.clone();
            field["type"][key] = value;
            assert!(!money_matches(&field, &ty, &fields), "type.{key}");
        }

        for constraints in [
            json!({ "min": "0.01", "max": "100000.00", "nullable": false }),
            json!({ "min": "0.01", "max": "100000.00", "nullable": true }),
            json!({ "min": "0.01", "max": "100000.00", "pattern": "^[0-9]+$" }),
            json!({ "min": "0.01", "max": "100000.00", "extra": true }),
            json!({ "min": "0.00", "max": "100000.00" }),
            json!({ "min": 1, "max": "100000.00" }),
        ] {
            let mut field = valid.clone();
            field["constraints"] = constraints;
            assert!(!money_matches(&field, &ty, &fields));
        }

        let mut missing_id = valid.clone();
        assert!(
            missing_id
                .as_object_mut()
                .and_then(|map| map.remove("id"))
                .is_some()
        );
        let mut empty_id = valid.clone();
        empty_id["id"] = json!("");
        let mut numeric_id = valid.clone();
        numeric_id["id"] = json!(7);
        let mut missing_constraints = valid.clone();
        assert!(
            missing_constraints
                .as_object_mut()
                .and_then(|map| map.remove("constraints"))
                .is_some()
        );
        let mut wrong_scale = valid;
        wrong_scale["type"]["scale"] = json!(4);

        for bad in [
            Value::Null,
            json!([]),
            json!({}),
            missing_id,
            empty_id,
            numeric_id,
            missing_constraints,
            wrong_scale,
        ] {
            assert!(!money_matches(&bad, &ty, &fields));
        }
    }

    #[test]
    fn same_record_prices_accept_only_required_iso_currency_sets() {
        let ty = price_ty(2, "0.01", "100000.00", None);
        let price = price_field(
            "unit_price",
            &json!({ "links": [], "property": "currency" }),
        );
        for (codes, accepted) in [
            (vec!["EUR", "USD"], true),
            (vec!["EGP", "USD"], true),
            (vec!["EGP"], true),
            (vec!["USD", "ZZZ"], false),
            (vec!["usd"], false),
            (vec![" USD"], false),
            (vec![], false),
        ] {
            let currency = CoreType::Enum {
                values: codes.iter().copied().map(str::to_owned).collect(),
            };
            let mut shape = monied_shape(&ty);
            shape.insert("currency".to_owned(), currency.clone());
            assert_eq!(money_matches(&price, &ty, &shape), accepted, "{codes:?}");
            shape.insert(
                "currency".to_owned(),
                CoreType::Option {
                    inner: Box::new(currency),
                },
            );
            assert!(!money_matches(&price, &ty, &shape), "{codes:?}");
        }
    }

    #[test]
    fn rejects_optional_incompatible_and_ambiguous_combinations() {
        let ty = price_ty(2, "0.01", "100000.00", None);
        let valid = price_field(
            "unit_price",
            &json!({ "links": [], "property": "currency" }),
        );

        let optional_ty = CoreType::Option {
            inner: Box::new(ty.clone()),
        };
        let mut nullable_field = valid.clone();
        nullable_field["constraints"]["nullable"] = json!(true);
        assert!(matches_stored(&nullable_field, &optional_ty, true));
        assert!(!money_matches(
            &nullable_field,
            &optional_ty,
            &monied_shape(&optional_ty)
        ));

        let optional_currency = Shape::from([
            (
                "currency".to_owned(),
                CoreType::Option {
                    inner: Box::new(CoreType::Currency),
                },
            ),
            ("unit_price".to_owned(), ty.clone()),
        ]);
        assert!(!money_matches(&valid, &ty, &optional_currency));

        let quantity_ty = CoreType::Quantity(Box::new(QuantityTy {
            amount: DecimalTy {
                scale: 2,
                lo: DecimalLiteral("0.01".to_owned()),
                hi: DecimalLiteral("100000.00".to_owned()),
                rounding: None,
            },
            unit: UnitRef {
                system: UnitSystem::Ucum,
                code: "kg".to_owned(),
            },
        }));
        let mut quantity_field = valid.clone();
        quantity_field["type"]["unit"] = json!({ "system": "ucum", "code": "kg" });
        assert!(matches_stored(&quantity_field, &quantity_ty, true));
        assert!(!money_matches(
            &quantity_field,
            &quantity_ty,
            &monied_shape(&quantity_ty)
        ));

        let inverted_ty = price_ty(2, "100.00", "0.01", None);
        let mut inverted_field = valid.clone();
        inverted_field["constraints"] = json!({ "min": "100.00", "max": "0.01" });
        assert!(!money_matches(
            &inverted_field,
            &inverted_ty,
            &monied_shape(&inverted_ty)
        ));

        for other_ty in [
            CoreType::Bool,
            CoreType::Currency,
            CoreType::Text { max_bytes: 16 },
            CoreType::Int(IntRange { lo: 0, hi: 10 }),
        ] {
            assert!(!money_matches(&valid, &other_ty, &monied_shape(&ty)));
        }

        for wrong_currency_ty in [
            CoreType::Text { max_bytes: 3 },
            CoreType::Enum {
                values: BTreeSet::from(["EUR".to_owned(), "units".to_owned()]),
            },
            CoreType::Bool,
            ty.clone(),
        ] {
            let shape = Shape::from([
                ("currency".to_owned(), wrong_currency_ty),
                ("unit_price".to_owned(), ty.clone()),
            ]);
            assert!(!money_matches(&valid, &ty, &shape));
        }

        let missing_currency = Shape::from([("unit_price".to_owned(), ty.clone())]);
        assert!(!money_matches(&valid, &ty, &missing_currency));

        let self_ref = price_field("currency", &json!({ "links": [], "property": "currency" }));
        assert!(!money_matches(
            &self_ref,
            &ty,
            &Shape::from([("currency".to_owned(), CoreType::Currency)])
        ));

        let conflicting_declared = Shape::from([
            ("currency".to_owned(), CoreType::Currency),
            ("unit_price".to_owned(), CoreType::Bool),
        ]);
        assert!(!money_matches(&valid, &ty, &conflicting_declared));

        for additivity in ["additive", "semi_additive"] {
            let candidate = money_field(
                "unit_price",
                &json!({ "links": [], "property": "currency" }),
                additivity,
            );
            assert!(!money_matches(&candidate, &ty, &optional_currency));
            assert!(!money_matches(&candidate, &ty, &missing_currency));
            assert!(!money_matches(&candidate, &ty, &conflicting_declared));

            let mut with_unit_source = candidate.clone();
            with_unit_source["type"]["unitSource"] = json!(["unit_code"]);
            assert!(!money_matches(&with_unit_source, &ty, &monied_shape(&ty)));

            let mut with_per_unit = candidate;
            with_per_unit["type"]["perUnit"] = json!({ "system": "ucum", "code": "kg" });
            assert!(!money_matches(&with_per_unit, &ty, &monied_shape(&ty)));

            let empty_source = money_field(
                "unit_price",
                &json!({ "links": [], "property": "" }),
                additivity,
            );
            assert!(!money_matches(
                &empty_source,
                &ty,
                &Shape::from([
                    (String::new(), CoreType::Currency),
                    ("unit_price".to_owned(), ty.clone()),
                ])
            ));
        }
    }
}
