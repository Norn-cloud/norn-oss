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
use norn_testkit::hegel::generators as gs;

#[test]
fn val_round_adapter_matches_signed_integer_reference() {
    crate::checker_fixture::hegel(256, |tc| {
        let coefficient = tc.draw(
            gs::integers::<i32>()
                .min_value(-1_000_000_i32)
                .max_value(999999),
        );
        let mode = tc.draw(gs::integers::<usize>().max_value(4usize));

        use norn_ir::{PropertyType, Rounding, WholeNumber};
        let rounding = [
            Rounding::Refuse,
            Rounding::TowardZero,
            Rounding::HalfEven,
            Rounding::HalfAwayFromZero,
            Rounding::Floor,
        ][mode];
        let site = PropertyType::Decimal {
            additivity: norn_ir::PropertyAdditivity::Undeclared {},
            scale: WholeNumber(2),
            rounding: Some(rounding),
            unit: None,
            currency_source: None,
            per_unit: None,
            unit_source: Vec::new(),
        };
        let text = format!(
            "{}{}.{:03}",
            if coefficient < 0 { "-" } else { "" },
            coefficient.abs() / 1000,
            coefficient.abs() % 1000
        );
        let result = norn_expr::rescale_decimal(&site, &text.parse().expect("number"));
        if rounding == Rounding::Refuse && coefficient % 10 != 0 {
            assert!(result.is_err());
        } else {
            let base = coefficient / 10;
            let remainder = coefficient.abs() % 10;
            let increment = match rounding {
                Rounding::Refuse | Rounding::TowardZero => false,
                Rounding::HalfEven => remainder > 5 || (remainder == 5 && base % 2 != 0),
                Rounding::HalfAwayFromZero => remainder >= 5,
                Rounding::Floor => remainder != 0 && coefficient < 0,
            };
            let expected = base
                .checked_add(if increment { coefficient.signum() } else { 0 })
                .expect("bounded integer reference");
            let text = format!(
                "{}{}.{:02}",
                if expected < 0 { "-" } else { "" },
                expected.abs() / 100,
                expected.abs() % 100
            );
            assert_eq!(
                result.expect("representable"),
                text.parse::<norn_expr::Number>().expect("number")
            );
        }
    });
}
