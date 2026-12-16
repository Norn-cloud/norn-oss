#![doc = " Signed quotient primitive with inline Verus specifications for"]
#![doc = " `FOLD-ARITHMETIC` ordered decision rounding over full signed `i128` operands."]
#![doc = ""]
#![doc = " Registered in `crates/norn-skeleton-guard/verus-manifest.json` with"]
#![doc = " executable contracts and rational rounding lemmas specifying"]
#![doc = " `rounded_quotient_correct` across all five rounding policies, `i128::MIN` as"]
#![doc = " dividend or divisor, zero divisor, `i128::MIN / -1` overflow, and inexact"]
#![doc = " refusal."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
const MIN_MAGNITUDE: u128 = 0x8000_0000_0000_0000_0000_0000_0000_0000;

#[cfg_attr(verus_keep_ghost, verus_verify)]
const MAX_MAGNITUDE: u128 = 0x7fff_ffff_ffff_ffff_ffff_ffff_ffff_ffff;

#[doc = " Explicit rounding policy for signed quotient quantization (`FOLD-ARITHMETIC`)."]
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum Rounding {
    #[doc = " Reject any non-integral quotient."]
    Refuse,
    #[doc = " Discard the fractional magnitude (truncate toward zero)."]
    TowardZero,
    #[doc = " Select the nearest integer, breaking exact midpoints to the even integer."]
    HalfEven,
    #[doc = " Select the nearest integer, breaking exact midpoints away from zero."]
    HalfAwayFromZero,
    #[doc = " Select the greatest integer at or below the exact quotient."]
    Floor,
}

#[doc = " Typed refusal for [`rounded_quotient`]. Every variant is reachable and"]
#[doc = " corresponds to a disjoint refusal condition over full signed `i128` inputs."]
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum QuotientRefusal {
    #[doc = " The denominator is zero."]
    ZeroDivisor,
    #[doc = " The exact quotient exceeds the signed 128-bit range (`i128::MIN / -1`)."]
    Overflow,
    #[doc = " The exact quotient is not an integer and the policy is [`Rounding::Refuse`]."]
    Inexact,
}

#[cfg(not(verus_keep_ghost))]
impl QuotientRefusal {
    #[doc = " Static refusal message for each disjoint `FOLD-ARITHMETIC` refusal."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZeroDivisor => "zero divisor",
            Self::Overflow => "quotient overflow",
            Self::Inexact => "inexact result refused",
        }
    }

    #[doc = " Stable refusal message matching `FOLD-ARITHMETIC` diagnostics."]
    #[must_use]
    pub const fn message(self) -> &'static str {
        self.as_str()
    }
}

#[cfg(not(verus_keep_ghost))]
impl From<QuotientRefusal> for &'static str {
    fn from(refusal: QuotientRefusal) -> Self {
        refusal.as_str()
    }
}

#[cfg(not(verus_keep_ghost))]
impl std::fmt::Display for QuotientRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(not(verus_keep_ghost))]
impl std::error::Error for QuotientRefusal {}

#[cfg(not(verus_keep_ghost))]
impl Rounding {
    #[doc = " Convert a [`norn_ir::Rounding`] policy into [`Rounding`] in `const` contexts."]
    #[must_use]
    pub const fn from_ir(mode: norn_ir::Rounding) -> Self {
        match mode {
            norn_ir::Rounding::Refuse => Self::Refuse,
            norn_ir::Rounding::TowardZero => Self::TowardZero,
            norn_ir::Rounding::HalfEven => Self::HalfEven,
            norn_ir::Rounding::HalfAwayFromZero => Self::HalfAwayFromZero,
            norn_ir::Rounding::Floor => Self::Floor,
        }
    }
}

#[cfg(not(verus_keep_ghost))]
impl From<norn_ir::Rounding> for Rounding {
    fn from(mode: norn_ir::Rounding) -> Self {
        Self::from_ir(mode)
    }
}

#[cfg(not(verus_keep_ghost))]
impl From<Rounding> for norn_ir::Rounding {
    fn from(mode: Rounding) -> Self {
        match mode {
            Rounding::Refuse => Self::Refuse,
            Rounding::TowardZero => Self::TowardZero,
            Rounding::HalfEven => Self::HalfEven,
            Rounding::HalfAwayFromZero => Self::HalfAwayFromZero,
            Rounding::Floor => Self::Floor,
        }
    }
}

#[cfg(verus_keep_ghost)]
verus! {
    #[doc = " Mathematical absolute value on unbounded integers."]
    pub open spec fn abs_int(x: int) -> int {
        if x < 0 { -x } else { x }
    }

    #[doc = " Sign-normalized numerator for a nonzero divisor, preserving `n / d`."]
    pub open spec fn norm_num(n: int, d: int) -> int {
        if d > 0 { n } else { -n }
    }

    #[doc = " Sign-normalized positive denominator for a nonzero divisor."]
    pub open spec fn norm_den(d: int) -> int {
        if d > 0 { d } else { -d }
    }

    #[doc = " Signed 128-bit coefficient range (`-2^127 <= value < 2^127`)."]
    pub open spec fn fits_i128(value: int) -> bool {
        (i128::MIN as int) <= value && value <= (i128::MAX as int)
    }

    #[doc = " Project a production quotient result to the written-semantics `Option<int>`:"]
    #[doc = " any refusal maps to `None`, matching `QuotientProof.lean::project`."]
    pub open spec fn project(result: Result<i128, QuotientRefusal>) -> Option<int> {
        match result {
            Ok(value) => Some(value as int),
            Err(_) => None,
        }
    }

    #[doc = " Non-circular relational specification of `roundRat(rounding, n / d) == Some(q)`:"]
    #[doc = " cross-multiplied by `norm_den(d) > 0` so no division or remainder appears."]
    pub open spec fn rounds_to(rounding: Rounding, n: int, d: int, q: int) -> bool {
        let num = norm_num(n, d);
        let den = norm_den(d);
        d != 0 && match rounding {
            Rounding::Refuse => q * den == num,
            Rounding::TowardZero => {
                if num >= 0 {
                    q * den <= num && num < (q + 1) * den
                } else {
                    (q - 1) * den < num && num <= q * den
                }
            }
            Rounding::Floor => q * den <= num && num < (q + 1) * den,
            Rounding::HalfEven => {
                let err = abs_int(num - q * den);
                2 * err <= den && (2 * err == den ==> q % 2 == 0)
            }
            Rounding::HalfAwayFromZero => {
                if num >= 0 {
                    2 * q * den - den <= 2 * num && 2 * num < 2 * q * den + den
                } else {
                    2 * q * den - den < 2 * num && 2 * num <= 2 * q * den + den
                }
            }
        }
    }

    #[doc = " Functional rational rounding semantics matching `RoundingReference.lean::roundRat`."]
    #[doc = " Returns `None` on zero divisor or on a non-integral quotient under `Rounding::Refuse`."]
    pub open spec fn round_rat(rounding: Rounding, n: int, d: int) -> Option<int> {
        if d == 0 {
            None
        } else {
            let num = norm_num(n, d);
            let den = norm_den(d);
            let fl = num / den;
            let rem = num % den;
            match rounding {
                Rounding::Refuse => {
                    if rem == 0 {
                        Some(fl)
                    } else {
                        None
                    }
                }
                Rounding::TowardZero => {
                    if num >= 0 || rem == 0 {
                        Some(fl)
                    } else {
                        Some(fl + 1)
                    }
                }
                Rounding::Floor => Some(fl),
                Rounding::HalfEven => {
                    if 2 * rem < den {
                        Some(fl)
                    } else if 2 * rem > den {
                        Some(fl + 1)
                    } else if fl % 2 == 0 {
                        Some(fl)
                    } else {
                        Some(fl + 1)
                    }
                }
                Rounding::HalfAwayFromZero => {
                    if num >= 0 {
                        Some((2 * num + den) / (2 * den))
                    } else {
                        Some(-((-2 * num + den) / (2 * den)))
                    }
                }
            }
        }
    }

    #[doc = " FOLD-ARITHMETIC quotient specification matching `RoundingReference.lean::quantize`."]
    pub open spec fn quantize(rounding: Rounding, n: int, d: int) -> Option<int> {
        match round_rat(rounding, n, d) {
            Some(q) => {
                if fits_i128(q) {
                    Some(q)
                } else {
                    None
                }
            }
            None => None,
        }
    }

    spec fn signed_value(mag: int, negative: bool) -> int {
        if negative { -mag } else { mag }
    }

    spec fn spec_round_away(
        rounding: Rounding,
        quotient_mag: int,
        remainder_mag: int,
        divisor_mag: int,
        negative: bool,
    ) -> bool {
        match rounding {
            Rounding::Refuse | Rounding::TowardZero => false,
            Rounding::Floor => negative,
            Rounding::HalfEven => {
                2 * remainder_mag > divisor_mag
                    || (2 * remainder_mag == divisor_mag && quotient_mag % 2 != 0)
            }
            Rounding::HalfAwayFromZero => 2 * remainder_mag >= divisor_mag,
        }
    }

    proof fn lemma_euclid_div_mod(a: int, b: int)
        by (nonlinear_arith)
        requires b > 0,
        ensures
            a == (a / b) * b + (a % b),
            0 <= a % b && a % b < b,
    {}

    proof fn lemma_mul_lt_of_le_pos(x: int, y: int, b: int)
        by (nonlinear_arith)
        requires x < y, b > 0,
        ensures x * b + b <= y * b,
    {}

    proof fn lemma_mul_gap_at_least_two(x: int, y: int, b: int)
        by (nonlinear_arith)
        requires x + 2 <= y, b > 0,
        ensures x * b + 2 * b <= y * b,
    {}

    proof fn lemma_mul_step(q: int, d: int)
        by (nonlinear_arith)
        ensures
            (q + 1) * d == q * d + d,
            (q - 1) * d == q * d - d,
            (-q) * d == -(q * d),
            (-q - 1) * d == -(q * d) - d,
            q * (2 * d) == 2 * (q * d),
            2 * q * d == 2 * (q * d),
            (-q) * (2 * d) == -(2 * (q * d)),
            2 * (-q) * d == -(2 * (q * d)),
            2 * (-q - 1) * d == -(2 * (q * d)) - 2 * d,
            2 * (q + 1) * d == 2 * (q * d) + 2 * d,
    {}

    proof fn lemma_parity(x: int)
        by (nonlinear_arith)
        ensures
            x % 2 == 0 || x % 2 == 1,
            (x % 2 == 0) <==> ((-x) % 2 == 0),
            (x % 2 == 0) <==> ((x + 1) % 2 == 1),
            (x % 2 == 1) <==> ((x + 1) % 2 == 0),
            (x % 2 == 1) <==> ((-x - 1) % 2 == 0),
    {}

    proof fn lemma_mul_bound_ge_two(num_mag: int, den_mag: int, q_mag: int, rem_mag: int)
        by (nonlinear_arith)
        requires
            den_mag >= 1,
            q_mag >= 0,
            rem_mag >= 0,
            num_mag == q_mag * den_mag + rem_mag,
        ensures
            q_mag * den_mag >= 0,
            num_mag == 0 ==> q_mag == 0 && rem_mag == 0,
            den_mag == 1 && rem_mag == 0 ==> q_mag == num_mag,
            den_mag >= 2 ==> 2 * q_mag + rem_mag <= num_mag,
    {}

    proof fn lemma_norm_exact(q: int, n: int, d: int)
        by (nonlinear_arith)
        requires d != 0, q * d == n,
        ensures q * (if d > 0 { d } else { -d }) == (if d > 0 { n } else { -n }),
    {}

    proof fn lemma_div_mod_unique(a: int, b: int, q: int, r: int)
        requires
            b > 0,
            a == q * b + r,
            0 <= r && r < b,
        ensures
            a / b == q,
            a % b == r,
    {
        lemma_euclid_div_mod(a, b);
        let q2 = a / b;
        let r2 = a % b;
        if q < q2 {
            lemma_mul_lt_of_le_pos(q, q2, b);
            assert(q * b + r < q2 * b + r2);
        } else if q2 < q {
            lemma_mul_lt_of_le_pos(q2, q, b);
            assert(q2 * b + r2 < q * b + r);
        }
        assert(q == q2);
        assert(q * b == q2 * b);
    }

    proof fn lemma_rounds_to_not_lt(rounding: Rounding, n: int, d: int, q1: int, q2: int)
        requires
            q1 < q2,
            rounds_to(rounding, n, d, q1),
            rounds_to(rounding, n, d, q2),
        ensures false,
    {
        let num = norm_num(n, d);
        let den = norm_den(d);
        lemma_mul_lt_of_le_pos(q1, q2, den);
        lemma_mul_step(q1, den);
        lemma_mul_step(q2, den);
        match rounding {
            Rounding::Refuse | Rounding::Floor => {}
            Rounding::TowardZero => {
                if num < 0 && q1 < q2 - 1 {
                    lemma_mul_lt_of_le_pos(q1, q2 - 1, den);
                }
            }
            Rounding::HalfEven => {
                if q1 + 2 <= q2 {
                    lemma_mul_gap_at_least_two(q1, q2, den);
                } else {
                    assert(q2 == q1 + 1);
                    lemma_parity(q1);
                }
            }
            Rounding::HalfAwayFromZero => {}
        }
    }

    #[doc = " Uniqueness: at most one integer satisfies `rounds_to` for any mode and operands."]
    pub proof fn rounds_to_unique(rounding: Rounding, n: int, d: int, q1: int, q2: int)
        requires
            rounds_to(rounding, n, d, q1),
            rounds_to(rounding, n, d, q2),
        ensures q1 == q2,
    {
        if q1 < q2 {
            lemma_rounds_to_not_lt(rounding, n, d, q1, q2);
        } else if q2 < q1 {
            lemma_rounds_to_not_lt(rounding, n, d, q2, q1);
        }
    }

    #[doc = " Equivalence between the functional rational rounding semantics `round_rat`"]
    #[doc = " and the division-free cross-multiplied relation `rounds_to`."]
    pub proof fn round_rat_iff_rounds_to(rounding: Rounding, n: int, d: int, q: int)
        ensures (round_rat(rounding, n, d) == Some(q)) <==> rounds_to(rounding, n, d, q),
    {
        if d == 0 {
            return;
        }
        let num = norm_num(n, d);
        let den = norm_den(d);
        lemma_euclid_div_mod(num, den);
        let fl = num / den;
        let rem = num % den;
        lemma_mul_step(fl, den);
        lemma_mul_step(q, den);

        match rounding {
            Rounding::Refuse => {
                if q * den == num {
                    lemma_div_mod_unique(num, den, q, 0);
                }
            }
            Rounding::Floor => {
                if q * den <= num && num < (q + 1) * den {
                    lemma_div_mod_unique(num, den, q, num - q * den);
                }
            }
            Rounding::TowardZero => {
                if num >= 0 {
                    if q * den <= num && num < (q + 1) * den {
                        lemma_div_mod_unique(num, den, q, num - q * den);
                    }
                } else if (q - 1) * den < num && num <= q * den {
                    if num == q * den {
                        lemma_div_mod_unique(num, den, q, 0);
                    } else {
                        lemma_div_mod_unique(num, den, q - 1, num - (q - 1) * den);
                    }
                }
            }
            Rounding::HalfEven => {
                lemma_parity(fl);
                let target = if 2 * rem < den {
                    fl
                } else if 2 * rem > den {
                    fl + 1
                } else if fl % 2 == 0 {
                    fl
                } else {
                    fl + 1
                };
                assert(rounds_to(Rounding::HalfEven, n, d, target));
                if rounds_to(Rounding::HalfEven, n, d, q) {
                    rounds_to_unique(Rounding::HalfEven, n, d, q, target);
                }
            }
            Rounding::HalfAwayFromZero => {
                if num >= 0 {
                    let t = (2 * num + den) / (2 * den);
                    lemma_euclid_div_mod(2 * num + den, 2 * den);
                    lemma_mul_step(t, den);
                    if 2 * q * den - den <= 2 * num && 2 * num < 2 * q * den + den {
                        lemma_div_mod_unique(
                            2 * num + den,
                            2 * den,
                            q,
                            (2 * num + den) - q * (2 * den),
                        );
                    }
                } else {
                    let u = (-2 * num + den) / (2 * den);
                    lemma_euclid_div_mod(-2 * num + den, 2 * den);
                    lemma_mul_step(u, den);
                    if 2 * q * den - den < 2 * num && 2 * num <= 2 * q * den + den {
                        lemma_div_mod_unique(
                            -2 * num + den,
                            2 * den,
                            -q,
                            (-2 * num + den) - (-q) * (2 * den),
                        );
                    }
                }
            }
        }
    }

    #[doc = " An exact integral quotient that fits in `i128` is returned unchanged by"]
    #[doc = " every rounding policy."]
    pub proof fn quantize_exact_integral(rounding: Rounding, n: int, d: int, q: int)
        requires
            d != 0,
            q * d == n,
            fits_i128(q),
        ensures
            rounds_to(rounding, n, d, q),
            quantize(rounding, n, d) == Some(q),
    {
        let num = norm_num(n, d);
        let den = norm_den(d);
        lemma_norm_exact(q, n, d);
        lemma_mul_step(q, den);
        assert(q * den == num);
        assert(rounds_to(rounding, n, d, q));
        round_rat_iff_rounds_to(rounding, n, d, q);
    }

    #[doc = " Sign symmetry for `Refuse`, `TowardZero`, `HalfEven`, and `HalfAwayFromZero`:"]
    #[doc = " negating either operand negates the exact rounded quotient."]
    pub proof fn rounds_to_symmetric(rounding: Rounding, n: int, d: int, q: int)
        requires
            rounding != Rounding::Floor,
            rounds_to(rounding, n, d, q),
        ensures
            rounds_to(rounding, -n, d, -q),
            rounds_to(rounding, n, -d, -q),
    {
        let num = norm_num(n, d);
        let den = norm_den(d);
        lemma_mul_step(q, den);
        lemma_mul_step(-q, den);
        lemma_parity(q);
        if num == 0 {
            lemma_mul_step(0, den);
            assert(rounds_to(rounding, n, d, 0));
            rounds_to_unique(rounding, n, d, q, 0);
            assert(q == 0);
        }
    }

    proof fn lemma_exact_case(
        rounding: Rounding,
        numerator: i128,
        denominator: i128,
        quotient_mag: u128,
        negative: bool,
        out: Result<i128, QuotientRefusal>,
    )
        requires
            denominator != 0,
            negative == ((numerator < 0) != (denominator < 0)),
            abs_int(numerator as int) == (quotient_mag as int) * abs_int(denominator as int),
            out is Ok <==> fits_i128(signed_value(quotient_mag as int, negative)),
            out matches Ok(q) ==> q as int == signed_value(quotient_mag as int, negative),
            out is Err ==> out == Err(QuotientRefusal::Overflow),
        ensures
            project(out) == quantize(rounding, numerator as int, denominator as int),
            out matches Ok(q) ==> rounds_to(rounding, numerator as int, denominator as int, q as int),
            out != Err(QuotientRefusal::ZeroDivisor),
            (out == Err(QuotientRefusal::Overflow))
                <==> (numerator == i128::MIN && denominator == -1),
            out != Err(QuotientRefusal::Inexact),
            round_rat(Rounding::Refuse, numerator as int, denominator as int) is Some,
    {
        let n = numerator as int;
        let d = denominator as int;
        let num = norm_num(n, d);
        let den = norm_den(d);
        let num_mag = abs_int(n);
        let q_mag = quotient_mag as int;
        let q_int = signed_value(q_mag, negative);

        lemma_mul_bound_ge_two(num_mag, den, q_mag, 0);
        lemma_mul_step(q_mag, den);
        lemma_mul_step(q_int, den);

        if n == 0 {
            assert(q_mag == 0);
            assert(q_int == 0);
            assert(q_int * den == num);
        } else if !negative {
            assert(num == num_mag);
            assert(q_int == q_mag);
            assert(q_int * den == num);
        } else {
            assert(num == -num_mag);
            assert(q_int == -q_mag);
            assert(q_int * den == num);
        }

        assert(rounds_to(rounding, n, d, q_int));
        assert(rounds_to(Rounding::Refuse, n, d, q_int));
        round_rat_iff_rounds_to(rounding, n, d, q_int);
        round_rat_iff_rounds_to(Rounding::Refuse, n, d, q_int);

        if numerator == i128::MIN && denominator == -1 {
            assert(den == 1);
            assert(q_mag == num_mag);
            assert(!negative);
            assert(!fits_i128(q_int));
        } else if den == 1 {
            assert(q_mag == num_mag);
            if numerator == i128::MIN {
                assert(denominator == 1);
                assert(negative);
                assert(q_int == i128::MIN as int);
                assert(fits_i128(q_int));
            } else {
                assert(num_mag <= i128::MAX as int);
                assert(fits_i128(q_int));
            }
        } else {
            assert(den >= 2);
            assert(2 * q_mag <= num_mag);
            assert(num_mag <= MIN_MAGNITUDE as int);
            assert(q_mag <= i128::MAX as int);
            assert(fits_i128(q_int));
        }
    }

    proof fn lemma_inexact_refusal(
        numerator: i128,
        denominator: i128,
        quotient_mag: u128,
        remainder_mag: u128,
    )
        requires
            denominator != 0,
            0 < remainder_mag && (remainder_mag as int) < abs_int(denominator as int),
            abs_int(numerator as int)
                == (quotient_mag as int) * abs_int(denominator as int) + (remainder_mag as int),
        ensures
            round_rat(Rounding::Refuse, numerator as int, denominator as int) is None,
            quantize(Rounding::Refuse, numerator as int, denominator as int) is None,
            !(numerator == i128::MIN && denominator == -1),
    {
        let n = numerator as int;
        let d = denominator as int;
        let num = norm_num(n, d);
        let den = norm_den(d);
        let num_mag = abs_int(n);
        let q_mag = quotient_mag as int;
        let rem_mag = remainder_mag as int;

        lemma_mul_bound_ge_two(num_mag, den, q_mag, rem_mag);
        lemma_mul_step(q_mag, den);
        assert(den >= 2);
        assert(num_mag > 0);
        assert(n != 0);

        if (n < 0) == (d < 0) {
            assert(num == num_mag);
            lemma_div_mod_unique(num, den, q_mag, rem_mag);
            assert(num % den == rem_mag);
        } else {
            assert(num == -num_mag);
            assert((-q_mag - 1) * den + (den - rem_mag) == -(q_mag * den) - rem_mag);
            lemma_div_mod_unique(num, den, -q_mag - 1, den - rem_mag);
            assert(num % den == den - rem_mag);
        }
        assert(num % den != 0);
    }

    proof fn lemma_inexact_case(
        rounding: Rounding,
        numerator: i128,
        denominator: i128,
        quotient_mag: u128,
        remainder_mag: u128,
        negative: bool,
        round_away: bool,
        rounded_mag: u128,
        out: Result<i128, QuotientRefusal>,
    )
        requires
            denominator != 0,
            rounding != Rounding::Refuse,
            negative == ((numerator < 0) != (denominator < 0)),
            0 < remainder_mag && (remainder_mag as int) < abs_int(denominator as int),
            abs_int(numerator as int)
                == (quotient_mag as int) * abs_int(denominator as int) + (remainder_mag as int),
            round_away == spec_round_away(
                rounding,
                quotient_mag as int,
                remainder_mag as int,
                abs_int(denominator as int),
                negative,
            ),
            rounded_mag as int == if round_away {
                quotient_mag as int + 1
            } else {
                quotient_mag as int
            },
            rounded_mag <= MAX_MAGNITUDE,
            out is Ok <==> fits_i128(signed_value(rounded_mag as int, negative)),
            out matches Ok(q) ==> q as int == signed_value(rounded_mag as int, negative),
            out is Err ==> out == Err(QuotientRefusal::Overflow),
        ensures
            project(out) == quantize(rounding, numerator as int, denominator as int),
            out matches Ok(q) ==> rounds_to(rounding, numerator as int, denominator as int, q as int),
            out is Ok,
            !(numerator == i128::MIN && denominator == -1),
    {
        let n = numerator as int;
        let d = denominator as int;
        let num = norm_num(n, d);
        let den = norm_den(d);
        let num_mag = abs_int(n);
        let q_mag = quotient_mag as int;
        let rem_mag = remainder_mag as int;
        let final_mag = rounded_mag as int;
        let q_int = signed_value(final_mag, negative);

        lemma_mul_bound_ge_two(num_mag, den, q_mag, rem_mag);
        lemma_mul_step(q_mag, den);
        lemma_mul_step(q_int, den);
        lemma_parity(q_mag);

        assert(den >= 2);
        assert(num_mag > 0);
        assert(n != 0);
        assert(fits_i128(q_int));
        assert(out is Ok);

        if !negative {
            assert(num == num_mag);
            assert(num > 0);
            if round_away {
                assert(q_int == q_mag + 1);
                assert(q_int * den == q_mag * den + den);
                assert(2 * q_int * den == 2 * (q_mag * den) + 2 * den);
            } else {
                assert(q_int == q_mag);
                assert(q_int * den == q_mag * den);
                assert(2 * q_int * den == 2 * (q_mag * den));
            }
        } else {
            assert(num == -num_mag);
            assert(num < 0);
            if round_away {
                assert(q_int == -q_mag - 1);
                assert(q_int * den == -(q_mag * den) - den);
                assert((q_int + 1) * den == -(q_mag * den));
                assert(2 * q_int * den == -(2 * (q_mag * den)) - 2 * den);
            } else {
                assert(q_int == -q_mag);
                assert(q_int * den == -(q_mag * den));
                assert((q_int - 1) * den == -(q_mag * den) - den);
                assert(2 * q_int * den == -(2 * (q_mag * den)));
            }
        }

        assert(rounds_to(rounding, n, d, q_int));
        round_rat_iff_rounds_to(rounding, n, d, q_int);
    }

    #[doc = " Concrete boundary and non-vacuity witnesses over full-width `i128` edges:"]
    #[doc = " zero divisor, `i128::MIN / -1` overflow, `i128::MIN / 1`, `i128::MIN / i128::MIN`,"]
    #[doc = " exact `+1/2` and `-1/2` midpoints with `i128::MIN` as divisor, and `-3/2` tie-breaks."]
    proof fn quantize_boundary_witnesses()
        ensures
            quantize(Rounding::HalfEven, 1, 0) is None,
            quantize(Rounding::Refuse, i128::MIN as int, -1) is None,
            quantize(Rounding::Floor, i128::MIN as int, -1) is None,
            quantize(Rounding::Refuse, i128::MIN as int, 1) == Some(i128::MIN as int),
            quantize(Rounding::Refuse, i128::MIN as int, i128::MIN as int) == Some(1),
            quantize(Rounding::Refuse, -85070591730234615865843651857942052864int, i128::MIN as int)
                is None,
            quantize(Rounding::TowardZero, -85070591730234615865843651857942052864int, i128::MIN as int)
                == Some(0),
            quantize(Rounding::Floor, -85070591730234615865843651857942052864int, i128::MIN as int)
                == Some(0),
            quantize(Rounding::HalfEven, -85070591730234615865843651857942052864int, i128::MIN as int)
                == Some(0),
            quantize(Rounding::HalfAwayFromZero, -85070591730234615865843651857942052864int, i128::MIN as int)
                == Some(1),
            quantize(Rounding::Floor, 85070591730234615865843651857942052864int, i128::MIN as int)
                == Some(-1),
            quantize(Rounding::HalfEven, 85070591730234615865843651857942052864int, i128::MIN as int)
                == Some(0),
            quantize(Rounding::HalfAwayFromZero, 85070591730234615865843651857942052864int, i128::MIN as int)
                == Some(-1),
            quantize(Rounding::TowardZero, -3, 2) == Some(-1),
            quantize(Rounding::Floor, -3, 2) == Some(-2),
            quantize(Rounding::HalfEven, -3, 2) == Some(-2),
            quantize(Rounding::HalfAwayFromZero, -3, 2) == Some(-2),
    {
        let min_abs: int = 170141183460469231731687303715884105728int;
        let half_min: int = 85070591730234615865843651857942052864int;

        round_rat_iff_rounds_to(Rounding::Refuse, i128::MIN as int, -1, min_abs);
        round_rat_iff_rounds_to(Rounding::Floor, i128::MIN as int, -1, min_abs);
        quantize_exact_integral(Rounding::Refuse, i128::MIN as int, 1, i128::MIN as int);
        quantize_exact_integral(Rounding::Refuse, i128::MIN as int, i128::MIN as int, 1);

        lemma_div_mod_unique(half_min, min_abs, 0, half_min);
        round_rat_iff_rounds_to(Rounding::TowardZero, -half_min, i128::MIN as int, 0);
        round_rat_iff_rounds_to(Rounding::Floor, -half_min, i128::MIN as int, 0);
        round_rat_iff_rounds_to(Rounding::HalfEven, -half_min, i128::MIN as int, 0);
        round_rat_iff_rounds_to(Rounding::HalfAwayFromZero, -half_min, i128::MIN as int, 1);

        round_rat_iff_rounds_to(Rounding::Floor, half_min, i128::MIN as int, -1);
        round_rat_iff_rounds_to(Rounding::HalfEven, half_min, i128::MIN as int, 0);
        round_rat_iff_rounds_to(Rounding::HalfAwayFromZero, half_min, i128::MIN as int, -1);

        round_rat_iff_rounds_to(Rounding::TowardZero, -3, 2, -1);
        round_rat_iff_rounds_to(Rounding::Floor, -3, 2, -2);
        round_rat_iff_rounds_to(Rounding::HalfEven, -3, 2, -2);
        round_rat_iff_rounds_to(Rounding::HalfAwayFromZero, -3, 2, -2);

        rounds_to_unique(Rounding::HalfEven, -3, 2, -2, -2);
        rounds_to_symmetric(Rounding::HalfEven, -3, 2, -2);
        rounds_to_symmetric(Rounding::HalfAwayFromZero, -half_min, i128::MIN as int, 1);
    }
}

#[allow(
    clippy::as_conversions,
    clippy::cast_sign_loss,
    clippy::arithmetic_side_effects,
    reason = "i128::MIN has a dedicated unsigned branch; all other absolute values fit in i128"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r as int == abs_int(value as int),
))]
const fn unsigned_abs(value: i128) -> u128 {
    if value == i128::MIN {
        MIN_MAGNITUDE
    } else if value < 0_i128 {
        (-value) as u128
    } else {
        value as u128
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "caller checks denominator != 0 so divisor_mag >= 1; unsigned division cannot overflow"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires divisor_mag > 0,
    ensures
        r.0 as int == (dividend_mag as int) / (divisor_mag as int),
        r.1 as int == (dividend_mag as int) % (divisor_mag as int),
        dividend_mag as int == (r.0 as int) * (divisor_mag as int) + (r.1 as int),
        0 <= r.1 as int && (r.1 as int) < divisor_mag as int,
))]
const fn div_rem_mag(dividend_mag: u128, divisor_mag: u128) -> (u128, u128) {
    let quotient: u128 = dividend_mag / divisor_mag;
    let remainder: u128 = dividend_mag % divisor_mag;
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_euclid_div_mod(dividend_mag as int, divisor_mag as int);
    }
    (quotient, remainder)
}

#[allow(
    clippy::as_conversions,
    clippy::cast_possible_wrap,
    clippy::arithmetic_side_effects,
    reason = "MIN_MAGNITUDE is handled explicitly; remaining values fit in 0..=i128::MAX"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r is Ok <==> fits_i128(signed_value(magnitude as int, negative)),
    r matches Ok(val) ==> val as int == signed_value(magnitude as int, negative),
    r is Err ==> r == Err(QuotientRefusal::Overflow),
))]
const fn to_signed(magnitude: u128, negative: bool) -> Result<i128, QuotientRefusal> {
    if negative && magnitude == MIN_MAGNITUDE {
        return Ok(i128::MIN);
    }
    if magnitude > MAX_MAGNITUDE {
        return Err(QuotientRefusal::Overflow);
    }
    let signed: i128 = magnitude as i128;
    Ok(if negative { -signed } else { signed })
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "divisor 2 is a nonzero constant; unsigned parity cannot overflow"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires 0 < remainder_mag && remainder_mag < divisor_mag,
    ensures
        r is Err <==> rounding == Rounding::Refuse,
        r is Err ==> r == Err(QuotientRefusal::Inexact),
        r matches Ok(away) ==> away == spec_round_away(
            rounding,
            quotient_mag as int,
            remainder_mag as int,
            divisor_mag as int,
            negative,
        ),
))]
const fn should_round_away(
    rounding: Rounding,
    quotient_mag: u128,
    remainder_mag: u128,
    divisor_mag: u128,
    negative: bool,
) -> Result<bool, QuotientRefusal> {
    let complement: u128 = divisor_mag.wrapping_sub(remainder_mag);
    match rounding {
        Rounding::Refuse => Err(QuotientRefusal::Inexact),
        Rounding::TowardZero => Ok(false),
        Rounding::Floor => Ok(negative),
        Rounding::HalfEven => {
            let odd: bool = quotient_mag % 2_u128 == 1_u128;
            #[cfg(verus_keep_ghost)]
            proof! {
                lemma_parity(quotient_mag as int);
            }
            Ok(remainder_mag > complement || (remainder_mag == complement && odd))
        }
        Rounding::HalfAwayFromZero => Ok(remainder_mag >= complement),
    }
}

#[doc = " Quantize the exact signed quotient `numerator / denominator` to an `i128`"]
#[doc = " coefficient under `rounding`, satisfying `FOLD-ARITHMETIC` (`rounded_quotient_correct`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`QuotientRefusal::ZeroDivisor`] when `denominator == 0`,"]
#[doc = " [`QuotientRefusal::Overflow`] when the exact quotient overflows `i128`"]
#[doc = " (`i128::MIN / -1`), and [`QuotientRefusal::Inexact`] when the quotient is"]
#[doc = " not an integer and `rounding` is [`Rounding::Refuse`]."]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("rounded_quotient_correct")]
    project(r) == quantize(rounding, numerator as int, denominator as int),
    r matches Ok(q) ==> rounds_to(rounding, numerator as int, denominator as int, q as int),
    (r == Err(QuotientRefusal::ZeroDivisor)) <==> (denominator == 0),
    (r == Err(QuotientRefusal::Overflow))
        <==> (numerator == i128::MIN && denominator == -1),
    (r == Err(QuotientRefusal::Inexact))
        <==> (denominator != 0
            && rounding == Rounding::Refuse
            && round_rat(Rounding::Refuse, numerator as int, denominator as int) is None),
))]
pub const fn rounded_quotient(
    rounding: Rounding,
    numerator: i128,
    denominator: i128,
) -> Result<i128, QuotientRefusal> {
    if denominator == 0_i128 {
        return Err(QuotientRefusal::ZeroDivisor);
    }
    let dividend_mag: u128 = unsigned_abs(numerator);
    let divisor_mag: u128 = unsigned_abs(denominator);
    let negative: bool = (numerator < 0_i128) != (denominator < 0_i128);
    let (quotient_mag, remainder_mag) = div_rem_mag(dividend_mag, divisor_mag);
    if remainder_mag == 0_u128 {
        let exact_out = to_signed(quotient_mag, negative);
        #[cfg(verus_keep_ghost)]
        proof! {
            lemma_exact_case(rounding, numerator, denominator, quotient_mag, negative, exact_out);
        }
        return exact_out;
    }
    let decision = should_round_away(rounding, quotient_mag, remainder_mag, divisor_mag, negative);
    let round_away = match decision {
        Ok(away) => away,
        Err(refusal) => {
            #[cfg(verus_keep_ghost)]
            proof! {
                lemma_inexact_refusal(numerator, denominator, quotient_mag, remainder_mag);
            }
            return Err(refusal);
        }
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_mul_bound_ge_two(
            dividend_mag as int,
            divisor_mag as int,
            quotient_mag as int,
            remainder_mag as int,
        );
        assert(divisor_mag as int >= 2);
        assert(2 * (quotient_mag as int) + (remainder_mag as int) <= dividend_mag as int);
        assert(dividend_mag as int <= MIN_MAGNITUDE as int);
        assert(quotient_mag as int + 1 <= MAX_MAGNITUDE as int);
    }
    let rounded_mag: u128 = if round_away {
        quotient_mag.wrapping_add(1_u128)
    } else {
        quotient_mag
    };
    let out = to_signed(rounded_mag, negative);
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_inexact_case(
            rounding,
            numerator,
            denominator,
            quotient_mag,
            remainder_mag,
            negative,
            round_away,
            rounded_mag,
            out,
        );
    }
    out
}
