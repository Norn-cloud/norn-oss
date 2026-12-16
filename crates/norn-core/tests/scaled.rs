#![doc = " `norn_core::scaled` quotient, rescale and wrapper agreement over exhaustive finite"]
#![doc = " domains; the delegated primitives carry Verus proofs."]
use super::programs::{dec_of, number, root};
use Rounding::{Floor, HalfAwayFromZero, HalfEven, Refuse, TowardZero};
use norn_core::Dec;
use norn_core::scaled::{
    QuotientRefusal as Q, Rounding, ScaledArithmetic, ScaledOp, ScaledRefusal as R, binary,
    coefficient, divide, pow10, rescale, rounded_quotient,
};
use serde_json::{Value as Json, from_value};

const ALL_ROUNDINGS: [Rounding; 5] = [Refuse, TowardZero, HalfEven, HalfAwayFromZero, Floor];
fn rows(key: &str) -> &'static [Json] {
    super::programs::rows(root().get("scaled").and_then(|v| v.get(key)).unwrap())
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
#[test]
fn rounding_quotient_matches_the_wide_oracle() {
    let edges = rows("i128Edges").iter().map(number::<i128>);
    let mins = rows("i128MinCases")
        .iter()
        .flat_map(|row| [number::<i128>(&row[0]), number::<i128>(&row[1])]);
    let domain: Vec<i128> = (-128..128).chain(edges).chain(mins).collect();
    super::check_property(ALL_ROUNDINGS, |rounding| {
        for (num, den) in pairs(&domain) {
            assert_eq!(
                rounded_quotient(rounding, num, den),
                want_quotient(rounding, num, den),
                "{num}/{den}"
            );
        }
    });
    super::check_property(0_u8..=u8::MAX, |exp| {
        assert_eq!(pow10(exp), 10_i128.checked_pow(u32::from(exp)));
    });
}
#[test]
fn rescale_matches_the_quotient_oracle() {
    super::check_property(ALL_ROUNDINGS, |rounding| {
        for (source, target) in pairs(&[0_u8, 1, 2, 3]) {
            let (factor, den) = (pow10(target).unwrap(), pow10(source).unwrap());
            for num in -16_i128..=16 {
                let got = rescale(Dec::new(num, source).unwrap(), target, rounding);
                let lhs = got.map(|d| coefficient(target, d).unwrap());
                let rhs = want_quotient(rounding, num * factor, den).map_err(R::from);
                assert_eq!(lhs, rhs, "{num} {source}->{target}");
            }
        }
    });
}
#[test]
fn scaled_arithmetic_agrees_with_the_free_functions() {
    super::check_property(rows("binary"), |row| {
        let op: ScaledOp = from_value(row[0].clone()).unwrap();
        let rd: Rounding = from_value(row[4].clone()).unwrap();
        let (lhs, rhs, sc) = (dec_of(&row[1]), dec_of(&row[2]), number::<u8>(&row[3]));
        assert_eq!(
            binary(op, lhs, rhs, sc, rd),
            ScaledArithmetic::new(sc, rd).binary(op, lhs, rhs)
        );
    });
    super::check_property(rows("divide"), |row| {
        let rd: Rounding = from_value(row[3].clone()).unwrap();
        let (lhs, rhs, sc) = (dec_of(&row[0]), dec_of(&row[1]), number::<u8>(&row[2]));
        assert_eq!(
            divide(lhs, rhs, sc, rd),
            ScaledArithmetic::new(sc, rd).divide(lhs, rhs)
        );
    });
}
