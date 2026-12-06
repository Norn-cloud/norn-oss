#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! `check_property_type_defs`: the per-kind fixtures form
//! a valid catalog, and every diagnostic code has a negative case.

use std::collections::BTreeSet;

use norn_checker::{Diagnostic, check_property_type_defs, property_types::codes};
use norn_ir::{PropertyTypeDef, PropertyTypeName};

fn registry() -> BTreeSet<PropertyTypeName> {
    BTreeSet::from([PropertyTypeName("iso4217.currency_code".to_owned())])
}

fn defs(value: &serde_json::Value) -> Vec<PropertyTypeDef> {
    serde_json::from_str(&value.to_string()).expect("definitions decode")
}

fn findings(value: &serde_json::Value) -> Vec<(String, String)> {
    check_property_type_defs(&defs(value), &registry())
        .into_iter()
        .map(|Diagnostic { code, span, .. }| {
            (
                code.as_str().to_owned(),
                span.map(|span| span.pointer).unwrap_or_default(),
            )
        })
        .collect()
}

#[test]
fn a_ref_to_a_local_definition_inherits_its_kind_for_constraints() {
    let valid = serde_json::json!([
        { "name": "commerce.money", "type": { "kind": "decimal", "scale": 2 } },
        { "name": "commerce.unit_price", "type": { "kind": "ref", "name": "commerce.money" },
          "constraints": { "min": "0.01", "max": "99999.99" } },
        { "name": "commerce.list_price", "type": { "kind": "ref", "name": "commerce.unit_price" },
          "constraints": { "min": "0" } }
    ]);
    assert_eq!(findings(&valid), Vec::new());

    let invalid = serde_json::json!([
        { "name": "commerce.money", "type": { "kind": "decimal", "scale": 2 } },
        { "name": "commerce.unit_price", "type": { "kind": "ref", "name": "commerce.money" },
          "constraints": { "min": "0.001", "pattern": "^x$" } }
    ]);
    assert_eq!(
        findings(&invalid),
        vec![
            (
                codes::BOUND_EXCEEDS_SCALE.to_owned(),
                "/1/constraints/min".to_owned()
            ),
            (
                codes::CONSTRAINT_NOT_APPLICABLE.to_owned(),
                "/1/constraints/pattern".to_owned()
            ),
        ]
    );
}

#[test]
fn constraints_on_a_registry_ref_are_left_to_the_registry() {
    let value = serde_json::json!([
        { "name": "commerce.price_currency", "type": { "kind": "ref", "name": "iso4217.currency_code" },
          "constraints": { "nullable": true, "pattern": "^[A-Z]{3}$" } }
    ]);
    assert_eq!(findings(&value), Vec::new());
}

#[test]
fn ref_cycles_are_reported_on_each_member_only() {
    let value = serde_json::json!([
        { "name": "a.one", "type": { "kind": "ref", "name": "a.two" } },
        { "name": "a.two", "type": { "kind": "ref", "name": "a.one" } },
        { "name": "a.self", "type": { "kind": "ref", "name": "a.self" } },
        { "name": "a.into_cycle", "type": { "kind": "ref", "name": "a.one" } }
    ]);
    assert_eq!(
        findings(&value),
        vec![
            (codes::REF_CYCLE.to_owned(), "/0/type/name".to_owned()),
            (codes::REF_CYCLE.to_owned(), "/1/type/name".to_owned()),
            (codes::REF_CYCLE.to_owned(), "/2/type/name".to_owned()),
        ]
    );
}

#[test]
fn record_members_are_closed_typed_and_acyclic() {
    for (members, code) in [
        (
            serde_json::json!([]),
            "property_type.validation.empty_record",
        ),
        (
            serde_json::json!([{"id":"x","type":{"kind":"integer"}},{"id":"x","type":{"kind":"text"}}]),
            "property_type.validation.duplicate_member",
        ),
        (
            serde_json::json!([{"id":"x","type":{"kind":"ref","name":"missing.type"}}]),
            codes::UNKNOWN_REF,
        ),
        (
            serde_json::json!([{"id":"x","type":{"kind":"ref","name":"test.record"}}]),
            codes::REF_CYCLE,
        ),
        (
            serde_json::json!([{"id":"x","type":{"kind":"boolean"},"constraints":{"min":"1"}}]),
            codes::CONSTRAINT_NOT_APPLICABLE,
        ),
    ] {
        let result = findings(
            &serde_json::json!([{"name":"test.record","type":{"kind":"record","members":members}}]),
        );
        assert!(result.iter().any(|(found, _)| found == code), "{result:?}");
    }
}

#[test]
fn val_round_declarations_activate_the_shared_exact_site_binding() {
    for mode in [
        None,
        Some("refuse"),
        Some("toward_zero"),
        Some("half_even"),
        Some("half_away_from_zero"),
    ] {
        let mut ty = serde_json::json!({"kind":"decimal","scale":2});
        if let Some(mode) = mode {
            ty["rounding"] = mode.into();
        }
        let result = findings(&serde_json::json!([{"name":"a.amount","type":ty}]));
        assert_eq!(result, [], "{result:?}");
    }
}

proptest::proptest! {
    #[test]
    fn val_round_adapter_matches_signed_integer_reference(coefficient in -1_000_000_i32..1_000_000, mode in 0..5_usize) {
        use norn_ir::{PropertyType, Rounding, WholeNumber};
        let rounding = [Rounding::Refuse, Rounding::TowardZero, Rounding::HalfEven, Rounding::HalfAwayFromZero, Rounding::Floor][mode];
        let site = PropertyType::Decimal {
        additivity: norn_ir::PropertyAdditivity::Undeclared {},
 scale: WholeNumber(2), rounding: Some(rounding), unit: None, currency_source: None, per_unit: None, unit_source: Vec::new(), };
        let text = format!("{}{}.{:03}", if coefficient < 0 { "-" } else { "" }, coefficient.abs()/1000, coefficient.abs()%1000);
        let result = norn_expr::rescale_decimal(&site, &text.parse().expect("number"));
        if rounding == Rounding::Refuse && coefficient % 10 != 0 { proptest::prop_assert!(result.is_err()); }
        else {
            let base = coefficient / 10;
            let remainder = coefficient.abs() % 10;
            let increment = match rounding { Rounding::Refuse | Rounding::TowardZero => false, Rounding::HalfEven => remainder > 5 || (remainder == 5 && base % 2 != 0), Rounding::HalfAwayFromZero => remainder >= 5, Rounding::Floor => remainder != 0 && coefficient < 0 };
            let expected = base.checked_add(if increment { coefficient.signum() } else { 0 }).expect("bounded integer reference");
            let text = format!("{}{}.{:02}", if expected < 0 { "-" } else { "" }, expected.abs()/100, expected.abs()%100);
            proptest::prop_assert_eq!(result.expect("representable"), text.parse::<norn_expr::Number>().expect("number"));
        }
    }
}
