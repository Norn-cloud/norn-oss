//! `norn_core::scaled` refusal order, messages and boundaries. The delegated
//! primitives carry Verus proofs; the wrappers get exhaustive finite controls.

use norn_core::Dec;
use norn_core::scaled::{
    QuotientRefusal as Q, Rounding, ScaledArithmetic, ScaledOp, ScaledRefusal as R, binary,
    coefficient, divide, exact_binary, exact_compare, exact_result_scale, normalize, pow10,
    rescale, rounded_quotient, rounding_site, to_decimal,
};
use serde_json::{Value as Json, from_value};

use crate::programs::{dec_of, number, root, text};

use Rounding::{Floor, HalfAwayFromZero, HalfEven, Refuse, TowardZero};

const ALL_ROUNDINGS: [Rounding; 5] = [Refuse, TowardZero, HalfEven, HalfAwayFromZero, Floor];
const ALL_REFUSALS: [R; 18] = [
    R::RoundingUndeclared,
    R::InvalidSiteScale,
    R::ExactScaleOverflow,
    R::ExactScaleExceeded,
    R::NeedsRoundingSite,
    R::UnsupportedExactOperation,
    R::ExactCoefficientOverflow,
    R::DecimalRange,
    R::OutsideDeclaredScale,
    R::ScaledCoefficientOverflow,
    R::DivisionScaleOverflow,
    R::DividendOverflow,
    R::DivisorOverflow,
    R::ProductOverflow,
    R::UnsupportedScaledOperation,
    R::Quotient(Q::ZeroDivisor),
    R::Quotient(Q::Overflow),
    R::Quotient(Q::Inexact),
];

fn rows(key: &str) -> &'static [Json] {
    crate::programs::rows(
        root()
            .get("scaled")
            .and_then(|v| v.get(key))
            .expect("scaled"),
    )
}

fn pairs<T: Copy>(items: &[T]) -> impl Iterator<Item = (T, T)> + '_ {
    items
        .iter()
        .flat_map(move |&a| items.iter().map(move |&b| (a, b)))
}

fn want_quotient(rounding: Rounding, num: i128, den: i128) -> Result<i128, Q> {
    match (num, den) {
        (_, 0) => return Err(Q::ZeroDivisor),
        (i128::MIN, -1) => return Err(Q::Overflow),
        _ => {}
    }
    let (tz, away) = (num / den, num.signum() * den.signum());
    let (twice_rem, abs_den) = (2 * (num % den).unsigned_abs(), den.unsigned_abs());
    let up = match rounding {
        Refuse if twice_rem > 0 => return Err(Q::Inexact),
        Refuse | TowardZero => false,
        Floor => twice_rem > 0 && away < 0,
        HalfEven => twice_rem > abs_den || (twice_rem == abs_den && tz % 2 != 0),
        HalfAwayFromZero => twice_rem >= abs_den,
    };
    Ok(if up { tz + away } else { tz })
}

fn assert_dec_res(got: Result<Dec, R>, ok: &Json, err: &Json, normalized: bool) {
    if let Some(want) = ok.as_str() {
        let dec = got.unwrap();
        let shown = if normalized { normalize(dec) } else { dec };
        assert_eq!(shown.to_string(), want);
    } else if !ok.is_null() {
        assert_eq!(got.unwrap(), dec_of(ok));
    } else {
        assert_eq!(format!("{:?}", got.unwrap_err()), text(err));
    }
}

#[test]
fn rounding_quotient_laws_and_i128_min_boundaries() {
    let edges = rows("i128Edges").iter().map(number::<i128>);
    let domain: Vec<i128> = (-128..128).chain(edges).collect();
    for rounding in ALL_ROUNDINGS {
        for (num, den) in pairs(&domain) {
            let want = want_quotient(rounding, num, den);
            assert_eq!(rounded_quotient(rounding, num, den), want, "{num}/{den}");
        }
    }
    for row in rows("i128MinCases") {
        let (num, den) = (number::<i128>(&row[0]), number::<i128>(&row[1]));
        for (rounding, cell) in ALL_ROUNDINGS.into_iter().zip(row[2].as_array().unwrap()) {
            let quotient = text(cell);
            let want = (quotient != "inexact")
                .then(|| quotient.parse().unwrap())
                .ok_or(Q::Inexact);
            assert_eq!(rounded_quotient(rounding, num, den), want);
        }
    }
}

#[test]
fn to_decimal_coefficient_and_rescale_boundaries() {
    for exp in 0_u8..=40 {
        assert_eq!(pow10(exp), 10_i128.checked_pow(u32::from(exp)));
    }
    assert_eq!(pow10(u8::MAX), None);
    for row in rows("toDecimal") {
        let got = to_decimal(number::<i128>(&row[0]), number::<u8>(&row[1]));
        assert_eq!(got.is_ok(), row[2].as_bool().unwrap());
        if got.is_err() {
            assert_eq!(got, Err(R::DecimalRange));
        }
    }
    for row in rows("coefficient") {
        let got = format!("{:?}", coefficient(number::<u8>(&row[0]), dec_of(&row[1])));
        assert_eq!(got, text(&row[2]));
    }
    for row in rows("rescale") {
        let mode: Rounding = from_value(row[2].clone()).unwrap();
        assert_dec_res(
            rescale(dec_of(&row[0]), number::<u8>(&row[1]), mode),
            &row[3],
            &row[4],
            false,
        );
    }
    for rounding in ALL_ROUNDINGS {
        for (source, target) in pairs(&[0_u8, 1, 2, 3]) {
            let (factor, den) = (pow10(target).unwrap(), pow10(source).unwrap());
            for num in -16_i128..=16 {
                let got = rescale(Dec::new(num, source).unwrap(), target, rounding);
                let lhs = got.map(|d| coefficient(target, d).unwrap());
                let rhs = want_quotient(rounding, num * factor, den).map_err(R::from);
                assert_eq!(lhs, rhs, "{num} {source}->{target}");
            }
        }
    }
}

#[test]
fn exact_scale_compare_and_binary_refusal_order() {
    for row in rows("exactScale") {
        let op: ScaledOp = from_value(row[0].clone()).unwrap();
        let got = exact_result_scale(op, number(&row[1]), number(&row[2]));
        assert_eq!(format!("{got:?}"), text(&row[3]), "{row}");
    }
    for row in rows("exactCompare") {
        assert_eq!(
            format!("{:?}", exact_compare(dec_of(&row[0]), dec_of(&row[1]))),
            text(&row[2])
        );
    }
    for row in rows("exactBinary") {
        let op: ScaledOp = from_value(row[0].clone()).unwrap();
        assert_dec_res(
            exact_binary(op, dec_of(&row[1]), dec_of(&row[2])),
            &row[3],
            &row[4],
            false,
        );
    }
}

#[test]
fn scaled_binary_and_divide_laws() {
    for row in rows("binary") {
        let op: ScaledOp = from_value(row[0].clone()).unwrap();
        let rd: Rounding = from_value(row[4].clone()).unwrap();
        let (lhs, rhs, sc) = (dec_of(&row[1]), dec_of(&row[2]), number::<u8>(&row[3]));
        let got = binary(op, lhs, rhs, sc, rd);
        assert_eq!(got, ScaledArithmetic::new(sc, rd).binary(op, lhs, rhs));
        assert_dec_res(got, &row[5], &row[6], true);
    }
    for row in rows("divide") {
        let rd: Rounding = from_value(row[3].clone()).unwrap();
        let (lhs, rhs, sc) = (dec_of(&row[0]), dec_of(&row[1]), number::<u8>(&row[2]));
        let direct = divide(lhs, rhs, sc, rd);
        assert_eq!(direct, ScaledArithmetic::new(sc, rd).divide(lhs, rhs));
        assert_dec_res(direct, &row[4], &row[5], false);
    }
}

#[test]
fn rounding_site_and_refusal_messages() {
    for row in rows("roundingSite") {
        let inherited: Option<Rounding> = from_value(row[2].clone()).unwrap();
        let inherited = inherited.map(|mode| ScaledArithmetic::new(2, mode));
        let declared = from_value(row[1].clone()).unwrap();
        let got = rounding_site(number(&row[0]), declared, inherited, row[3] == true);
        assert_eq!(format!("{got:?}"), text(&row[4]), "{row}");
    }
    for (refusal, raw) in ALL_REFUSALS.into_iter().zip(rows("refusalMessages")) {
        let message = text(raw);
        assert_eq!(
            (
                <&'static str>::from(refusal),
                refusal.message(),
                refusal.to_string()
            ),
            (message, message, message.to_owned())
        );
    }
}
