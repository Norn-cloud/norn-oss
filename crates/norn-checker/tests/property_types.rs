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
    use norn_ir::Rounding::{Floor, HalfAwayFromZero, HalfEven, Refuse, TowardZero};
    use norn_ir::{PropertyType, WholeNumber};
    crate::checker_fixture::hegel(256, |tc| {
        let coefficient = tc.draw(crate::checker_fixture::ints(-1_000_000_i32, 999_999));
        let modes = vec![Refuse, TowardZero, HalfEven, HalfAwayFromZero, Floor];
        let rounding = tc.draw(gs::sampled_from(modes));
        let site = PropertyType::Decimal {
            additivity: norn_ir::PropertyAdditivity::Undeclared {},
            scale: WholeNumber(2),
            rounding: Some(rounding),
            unit: None,
            currency_source: None,
            per_unit: None,
            unit_source: Vec::new(),
        };
        let shown =
            |n: i32, unit: i32| format!("{}{}", if n < 0 { "-" } else { "" }, n.abs() / unit);
        let text = format!(
            "{}.{:03}",
            shown(coefficient, 1000),
            coefficient.abs() % 1000
        );
        let result = norn_expr::rescale_decimal(&site, &text.parse().expect("number"));
        if rounding == Refuse && coefficient % 10 != 0 {
            assert!(result.is_err());
            return;
        }
        let (base, remainder) = (coefficient / 10, coefficient.abs() % 10);
        let increment = match rounding {
            Refuse | TowardZero => false,
            HalfEven => remainder > 5 || (remainder == 5 && base % 2 != 0),
            HalfAwayFromZero => remainder >= 5,
            Floor => remainder != 0 && coefficient < 0,
        };
        let expected = base.checked_add(coefficient.signum() * i32::from(increment));
        let expected = expected.expect("bounded integer reference");
        let text = format!("{}.{:02}", shown(expected, 100), expected.abs() % 100);
        let expected = text.parse::<norn_expr::Number>().expect("number");
        assert_eq!(result.expect("representable"), expected);
    });
}
