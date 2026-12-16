#![doc = " Checked scaled-coefficient alignment, trailing-zero normalization, exact"]
#![doc = " powers of ten, and 96-bit decimal storage fit with inline Verus"]
#![doc = " specifications for `FOLD-SCALED` / `VAL-EXACT-1` / `VAL-ROUND`."]
#![doc = ""]
#![doc = " Registered in `crates/norn-skeleton-guard/verus-manifest.json` with"]
#![doc = " executable contracts and arithmetic lemmas specifying `pow10`,"]
#![doc = " `normalize_parts`, `coefficient` (`coefficient_correct`), and `to_decimal`"]
#![doc = " (`to_decimal_correct`) over full raw `(i128, u8)` inputs."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
const MIN_MAGNITUDE: u128 = 0x8000_0000_0000_0000_0000_0000_0000_0000;
#[cfg_attr(verus_keep_ghost, verus_verify)]
const MAX_MAGNITUDE: u128 = 0x7fff_ffff_ffff_ffff_ffff_ffff_ffff_ffff;

#[doc = " Maximum declared target scale accepted by `FOLD-SCALED` coefficient alignment."]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MAX_SCALED_SCALE: u8 = 18;

#[doc = " Maximum fractional digit count representable by a Ring-0 decimal (`scale <= 28`)."]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MAX_DECIMAL_SCALE: u8 = 28;

#[doc = " Largest positive 96-bit decimal mantissa (`2^96 - 1`)."]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MAX_DECIMAL_MANTISSA: i128 = 79_228_162_514_264_337_593_543_950_335;

#[doc = " Smallest negative 96-bit decimal mantissa (`-(2^96 - 1)`)."]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MIN_DECIMAL_MANTISSA: i128 = -79_228_162_514_264_337_593_543_950_335;

#[doc = " Largest exponent `exp` such that `10^exp` fits in signed 128-bit range."]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MAX_POW10_EXP: u8 = 38;

#[doc = " Validated raw decimal components `(mantissa, scale)` representing"]
#[doc = " `mantissa / 10^scale` within the 96-bit mantissa and `scale <= 28` bounds."]
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct DecimalParts {
    #[doc = " Signed 96-bit mantissa (`-(2^96 - 1) <= mantissa <= 2^96 - 1`)."]
    pub mantissa: i128,
    #[doc = " Fractional digit count (`0 <= scale <= 28`)."]
    pub scale: u8,
}

#[doc = " Typed refusal for [`coefficient`] and [`to_decimal`]. Every variant is"]
#[doc = " reachable and corresponds to a disjoint refusal condition matching"]
#[doc = " `FOLD-SCALED` / `ScaledProof.lean`."]
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum AlignmentRefusal {
    #[doc = " Target scale exceeds [`MAX_SCALED_SCALE`] (`18`) or the normalized"]
    #[doc = " value has nonzero fractional digits beyond the target scale."]
    OutsideDeclaredScale,
    #[doc = " The exact coefficient at the target scale overflows signed 128-bit range."]
    ScaledCoefficientOverflow,
    #[doc = " The scale exceeds [`MAX_DECIMAL_SCALE`] (`28`) or `|coefficient| >= 2^96`."]
    DecimalRange,
}

#[cfg(not(verus_keep_ghost))]
impl DecimalParts {
    #[doc = " Extract raw decimal components from a Ring-0 [`crate::Dec`]."]
    #[must_use]
    pub const fn from_dec(value: crate::Dec) -> Self {
        Self {
            mantissa: value.mantissa(),
            scale: value.scale(),
        }
    }

    #[doc = " Reconstruct a Ring-0 [`crate::Dec`] when within 96-bit / scale-28 bounds."]
    #[must_use]
    pub fn into_dec(self) -> Option<crate::Dec> {
        crate::Dec::new(self.mantissa, self.scale)
    }
}

#[cfg(not(verus_keep_ghost))]
impl From<crate::Dec> for DecimalParts {
    fn from(value: crate::Dec) -> Self {
        Self::from_dec(value)
    }
}

#[cfg(not(verus_keep_ghost))]
impl TryFrom<DecimalParts> for crate::Dec {
    type Error = AlignmentRefusal;

    fn try_from(parts: DecimalParts) -> Result<Self, Self::Error> {
        parts.into_dec().ok_or(AlignmentRefusal::DecimalRange)
    }
}

#[cfg(not(verus_keep_ghost))]
impl AlignmentRefusal {
    #[doc = " Static refusal message matching `FOLD-SCALED` diagnostics."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OutsideDeclaredScale => "number is outside the declared exact scale",
            Self::ScaledCoefficientOverflow => "scaled coefficient overflow",
            Self::DecimalRange => "number exceeds the exact decimal range",
        }
    }

    #[doc = " Stable refusal message matching `FOLD-SCALED` diagnostics."]
    #[must_use]
    pub const fn message(self) -> &'static str {
        self.as_str()
    }
}

#[cfg(not(verus_keep_ghost))]
impl From<AlignmentRefusal> for &'static str {
    fn from(refusal: AlignmentRefusal) -> Self {
        refusal.as_str()
    }
}

#[cfg(not(verus_keep_ghost))]
impl std::fmt::Display for AlignmentRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(not(verus_keep_ghost))]
impl std::error::Error for AlignmentRefusal {}

#[cfg(verus_keep_ghost)]
verus! {
    #[doc = " Mathematical absolute value on unbounded integers."]
    pub open spec fn abs_int(x: int) -> int { if x < 0 { -x } else { x } }

    #[doc = " Signed 128-bit integer range (`-2^127 <= value < 2^127`)."]
    pub open spec fn fits_i128(value: int) -> bool {
        (i128::MIN as int) <= value && value <= (i128::MAX as int)
    }

    #[doc = " Exact power of ten `10^n` over unbounded integers."]
    pub open spec fn pow10_int(n: nat) -> int decreases n {
        if n == 0 { 1 } else { 10 * pow10_int((n - 1) as nat) }
    }

    #[doc = " Exact power of two `2^n` over unbounded integers."]
    pub open spec fn pow2_int(n: nat) -> int decreases n {
        if n == 0 { 1 } else { 2 * pow2_int((n - 1) as nat) }
    }

    #[doc = " 96-bit decimal storage predicate matching `ScaledReference.lean::store`:"]
    #[doc = " `scale <= 28` and `-2^96 < coeff < 2^96`."]
    pub open spec fn fits_decimal(coeff: int, scale: nat) -> bool {
        scale <= MAX_DECIMAL_SCALE as nat && -pow2_int(96) < coeff && coeff < pow2_int(96)
    }

    #[doc = " Functional decimal storage specification matching `ScaledReference.lean::store`."]
    pub open spec fn store_decimal(coeff: int, scale: nat) -> Option<(int, nat)> {
        if fits_decimal(coeff, scale) { Some((coeff, scale)) } else { None }
    }

    #[doc = " Canonical trailing-zero-stripped form of `(m, s)`, matching"]
    #[doc = " `ScaledProof.lean::strip_spec`: same rational value and no trailing zero."]
    pub open spec fn is_canonical(m: int, s: nat, m_norm: int, s_norm: nat) -> bool {
        s_norm <= s
            && m_norm * pow10_int((s - s_norm) as nat) == m
            && (s_norm > 0 ==> m_norm % 10 != 0)
    }

    #[doc = " Non-circular relational specification of exact alignment of `m / 10^s`"]
    #[doc = " at `target_scale <= 18`: cross-multiplied by `10^s > 0` without division."]
    pub open spec fn aligns_to(target_scale: nat, mantissa: int, scale: nat, coeff: int) -> bool {
        target_scale <= MAX_SCALED_SCALE as nat
            && mantissa * pow10_int(target_scale) == coeff * pow10_int(scale)
    }

    #[doc = " Exact mathematical integer coefficient of `mantissa / 10^scale` at"]
    #[doc = " `target_scale <= 18`, or `None` when outside scale or non-integral."]
    pub open spec fn exact_coefficient(target_scale: nat, mantissa: int, scale: nat) -> Option<int> {
        let num = mantissa * pow10_int(target_scale);
        let den = pow10_int(scale);
        if target_scale <= MAX_SCALED_SCALE as nat && num % den == 0 { Some(num / den) } else { None }
    }

    #[doc = " `FOLD-SCALED` coefficient specification matching `ScaledReference.lean::coefficientSpec`."]
    pub open spec fn coefficient_spec(target_scale: nat, mantissa: int, scale: nat) -> Option<int> {
        match exact_coefficient(target_scale, mantissa, scale) {
            Some(c) => if fits_i128(c) { Some(c) } else { None },
            None => None,
        }
    }

    #[doc = " Project a coefficient alignment result to `Option<int>` (`ScaledProof.lean::projInt`)."]
    pub open spec fn project_coefficient(result: Result<i128, AlignmentRefusal>) -> Option<int> {
        match result { Ok(value) => Some(value as int), Err(_) => None }
    }

    #[doc = " Project a decimal fit result to `Option<(int, nat)>` (`ScaledProof.lean::projDec`)."]
    pub open spec fn project_decimal(
        result: Result<DecimalParts, AlignmentRefusal>,
    ) -> Option<(int, nat)> {
        match result { Ok(p) => Some((p.mantissa as int, p.scale as nat)), Err(_) => None }
    }

    spec fn signed_value(mag: int, negative: bool) -> int { if negative { -mag } else { mag } }

    proof fn lemma_euclid_div_mod(a: int, b: int)
        by (nonlinear_arith)
        requires b > 0,
        ensures a == (a / b) * b + (a % b), 0 <= a % b && a % b < b,
    {}
    proof fn lemma_mul_lt_of_le_pos(x: int, y: int, b: int)
        by (nonlinear_arith)
        requires x < y, b > 0,
        ensures x * b + b <= y * b,
    {}
    proof fn lemma_mul_alg(a: int, b: int, c: int)
        by (nonlinear_arith)
        ensures
            (a * b) * c == a * (b * c) && a * b == b * a && (-a) * b == -(a * b),
            a * (10 * b) == (a * b) * 10 && 0 * a == 0 && 0 * b == 0 && 1 * a == a && a * 1 == a,
    {}
    proof fn lemma_mul_cancel_pos(a: int, b: int, p: int)
        by (nonlinear_arith)
        requires p > 0, a * p == b * p,
        ensures a == b,
    {}
    proof fn lemma_mul_pos_factor(q: int, p: int, m: int)
        by (nonlinear_arith)
        requires m > 0, p >= 1, m == q * p,
        ensures q >= 1, q <= m,
    {}
    proof fn lemma_cancel_two_pos(a: int, b: int, p: int, q: int, r: int)
        by (nonlinear_arith)
        requires p > 0, q > 0, (a * p) * q == b * (p * (q * r)),
        ensures a == b * r,
    {}
    proof fn lemma_align_identity(a: int, p_strip: int, p_up: int, p_norm: int)
        by (nonlinear_arith)
        ensures (a * p_strip) * (p_up * p_norm) == (a * p_up) * (p_strip * p_norm),
    {}
    proof fn lemma_mul_gt_limit(mag: int, factor: int, limit: int, max_mag: int, limit_rem: int)
        by (nonlinear_arith)
        requires
            factor > 0 && limit == max_mag * factor + limit_rem,
            0 <= limit_rem && limit_rem < factor && mag > max_mag,
        ensures mag * factor > limit, (-mag) * factor < -limit,
    {}
    proof fn lemma_mul_le_limit(mag: int, factor: int, limit: int, max_mag: int, limit_rem: int)
        by (nonlinear_arith)
        requires
            factor > 0 && mag >= 0 && limit == max_mag * factor + limit_rem,
            0 <= limit_rem && limit_rem < factor && mag <= max_mag,
        ensures
            0 <= mag * factor && mag * factor <= limit,
            (-mag) * factor == -(mag * factor) && -limit <= (-mag) * factor,
    {}

    proof fn lemma_div_mod_unique(a: int, b: int, q: int, r: int)
        requires b > 0, a == q * b + r, 0 <= r && r < b,
        ensures a / b == q, a % b == r,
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
        assert(q == q2 && q * b == q2 * b);
    }

    proof fn lemma_divisible_sign(m: int, mag: int, p: int)
        requires p > 0, mag == abs_int(m),
        ensures (mag % p == 0) <==> (m % p == 0),
    {
        if m < 0 {
            if mag % p == 0 {
                lemma_euclid_div_mod(mag, p);
                lemma_mul_alg(mag / p, p, 1);
                lemma_div_mod_unique(m, p, -(mag / p), 0);
            }
            if m % p == 0 {
                lemma_euclid_div_mod(m, p);
                lemma_mul_alg(m / p, p, 1);
                lemma_div_mod_unique(mag, p, -(m / p), 0);
            }
        }
    }

    #[doc = " `10^n >= 1` for every natural exponent `n`."]
    pub proof fn lemma_pow10_pos(n: nat)
        ensures pow10_int(n) >= 1,
        decreases n,
    {
        if n > 0 { lemma_pow10_pos((n - 1) as nat); }
    }

    #[doc = " Monotonicity of `pow10_int`: `a <= b ==> 10^a <= 10^b`."]
    pub proof fn lemma_pow10_mono(a: nat, b: nat)
        requires a <= b,
        ensures pow10_int(a) <= pow10_int(b),
        decreases b - a,
    {
        if a < b { lemma_pow10_mono(a, (b - 1) as nat); lemma_pow10_pos((b - 1) as nat); }
    }

    #[doc = " Multiplicative law of exponents: `10^(a + b) == 10^a * 10^b`."]
    pub proof fn lemma_pow10_add(a: nat, b: nat)
        ensures pow10_int(a + b) == pow10_int(a) * pow10_int(b),
        decreases a,
    {
        if a > 0 {
            lemma_pow10_add((a - 1) as nat, b);
            assert(a + b == ((a - 1) + b) + 1);
            assert(pow10_int(a + b) == 10 * pow10_int(((a - 1) + b) as nat));
            assert(pow10_int(a) == 10 * pow10_int((a - 1) as nat));
            lemma_mul_alg(10, pow10_int((a - 1) as nat), pow10_int(b));
        }
    }

    proof fn lemma_pow10_powers()
        ensures
            pow10_int(0) == 1 && pow10_int(1) == 10 && pow10_int(2) == 100
                && pow10_int(3) == 1000 && pow10_int(4) == 10000 && pow10_int(5) == 100000
                && pow10_int(6) == 1000000 && pow10_int(7) == 10000000
                && pow10_int(8) == 100000000 && pow10_int(9) == 1000000000,
            pow10_int(10) == 10000000000int && pow10_int(16) == 10000000000000000int
                && pow10_int(18) == 1000000000000000000int
                && pow10_int(20) == 100000000000000000000int
                && pow10_int(30) == 1000000000000000000000000000000int
                && pow10_int(32) == 100000000000000000000000000000000int
                && pow10_int(38) == 100000000000000000000000000000000000000int,
    {
        assert(pow10_int(0) == 1); assert(pow10_int(1) == 10 * pow10_int(0));
        assert(pow10_int(2) == 10 * pow10_int(1)); assert(pow10_int(3) == 10 * pow10_int(2));
        assert(pow10_int(4) == 10 * pow10_int(3)); assert(pow10_int(5) == 10 * pow10_int(4));
        assert(pow10_int(6) == 10 * pow10_int(5)); assert(pow10_int(7) == 10 * pow10_int(6));
        assert(pow10_int(8) == 10 * pow10_int(7)); assert(pow10_int(9) == 10 * pow10_int(8));
        assert(pow10_int(10) == 10 * pow10_int(9));
        lemma_pow10_add(8, 8); lemma_pow10_add(16, 2); lemma_pow10_add(10, 10);
        lemma_pow10_add(20, 10); lemma_pow10_add(16, 16); lemma_pow10_add(30, 8);
        assert(
            100000000int * 100000000int == 10000000000000000int
                && 10000000000000000int * 100int == 1000000000000000000int
                && 10000000000int * 10000000000int == 100000000000000000000int
                && 100000000000000000000int * 10000000000int == 1000000000000000000000000000000int
                && 10000000000000000int * 10000000000000000int
                    == 100000000000000000000000000000000int
                && 1000000000000000000000000000000int * 100000000int
                    == 100000000000000000000000000000000000000int
        ) by (nonlinear_arith);
    }

    proof fn lemma_pow10_overflow(n: nat)
        requires n > MAX_POW10_EXP as nat,
        ensures pow10_int(n) > MIN_MAGNITUDE as int, !fits_i128(pow10_int(n)),
    { lemma_pow10_powers(); assert(pow10_int(39) == 10 * pow10_int(38)); lemma_pow10_mono(39, n); }

    proof fn lemma_pow2_add(a: nat, b: nat)
        ensures pow2_int(a + b) == pow2_int(a) * pow2_int(b),
        decreases a,
    {
        if a > 0 {
            lemma_pow2_add((a - 1) as nat, b);
            assert(a + b == ((a - 1) + b) + 1);
            assert(pow2_int(a + b) == 2 * pow2_int(((a - 1) + b) as nat));
            assert(pow2_int(a) == 2 * pow2_int((a - 1) as nat));
            lemma_mul_alg(2, pow2_int((a - 1) as nat), pow2_int(b));
        }
    }

    #[doc = " Exact evaluation of `2^96` tying [`MAX_DECIMAL_MANTISSA`] and"]
    #[doc = " [`MIN_DECIMAL_MANTISSA`] to `-2^96 < c < 2^96`."]
    pub proof fn lemma_pow2_96()
        ensures
            pow2_int(96) == 79228162514264337593543950336int,
            MAX_DECIMAL_MANTISSA as int == pow2_int(96) - 1,
            MIN_DECIMAL_MANTISSA as int == -pow2_int(96) + 1,
    {
        assert(pow2_int(0) == 1); assert(pow2_int(1) == 2 * pow2_int(0));
        assert(pow2_int(2) == 2 * pow2_int(1)); assert(pow2_int(3) == 2 * pow2_int(2));
        assert(pow2_int(4) == 2 * pow2_int(3)); assert(pow2_int(5) == 2 * pow2_int(4));
        assert(pow2_int(6) == 2 * pow2_int(5));
        lemma_pow2_add(6, 6); lemma_pow2_add(12, 12);
        lemma_pow2_add(24, 24); lemma_pow2_add(48, 48);
        assert(
            64int * 64int == 4096int
                && 4096int * 4096int == 16777216int
                && 16777216int * 16777216int == 281474976710656int
                && 281474976710656int * 281474976710656int == 79228162514264337593543950336int
        ) by (nonlinear_arith);
    }

    #[doc = " Every 96-bit decimal mantissa fits in `i128` (`ScaledProof.lean::store_of_not_fits`)."]
    pub proof fn store_decimal_implies_fits_i128(coeff: int, scale: nat)
        requires fits_decimal(coeff, scale),
        ensures fits_i128(coeff),
    { lemma_pow2_96(); }

    proof fn lemma_nonzero_not_div_pow10_64(mag: int)
        requires 0 < mag && mag <= MIN_MAGNITUDE as int,
        ensures mag % pow10_int(64) != 0,
    {
        lemma_pow10_overflow(64);
        lemma_div_mod_unique(mag, pow10_int(64), 0, mag);
    }

    proof fn lemma_strip_step(mag: int, scale: nat, places: nat, q: int)
        requires
            mag > 0 && places >= 1 && scale >= places && mag == q * pow10_int(places),
            scale < 2 * places || mag % pow10_int(2 * places) != 0,
        ensures q >= 1 && q <= mag && ((scale - places) < places || q % pow10_int(places) != 0),
    {
        let p = pow10_int(places);
        lemma_pow10_pos(places);
        lemma_mul_pos_factor(q, p, mag);
        if scale - places >= places && q % p == 0 {
            lemma_euclid_div_mod(q, p);
            assert(places + places == 2 * places);
            lemma_pow10_add(places, places);
            lemma_pow10_pos(2 * places);
            lemma_mul_alg(q / p, p, p);
            lemma_div_mod_unique(mag, pow10_int(2 * places), q / p, 0);
        }
    }

    proof fn lemma_scale_chain(a_m: int, a_s: nat, b_m: int, b_s: nat, c_m: int, c_s: nat)
        requires
            a_s <= b_s && b_s <= c_s,
            a_m * pow10_int((b_s - a_s) as nat) == b_m,
            b_m * pow10_int((c_s - b_s) as nat) == c_m,
        ensures a_m * pow10_int((c_s - a_s) as nat) == c_m,
    {
        let d1: nat = (b_s - a_s) as nat;
        let d2: nat = (c_s - b_s) as nat;
        assert(d1 + d2 == (c_s - a_s) as nat);
        lemma_pow10_add(d1, d2);
        lemma_mul_alg(a_m, pow10_int(d1), pow10_int(d2));
    }

    #[doc = " Uniqueness: at most one integer satisfies `aligns_to` for any operands."]
    pub proof fn aligns_to_unique(target_scale: nat, m: int, s: nat, c1: int, c2: int)
        requires aligns_to(target_scale, m, s, c1), aligns_to(target_scale, m, s, c2),
        ensures c1 == c2,
    { lemma_pow10_pos(s); lemma_mul_cancel_pos(c1, c2, pow10_int(s)); }

    #[doc = " Equivalence between functional `exact_coefficient` and division-free `aligns_to`."]
    pub proof fn exact_coefficient_iff_aligns_to(target_scale: nat, m: int, s: nat, c: int)
        ensures (exact_coefficient(target_scale, m, s) == Some(c)) <==> aligns_to(target_scale, m, s, c),
    {
        let num = m * pow10_int(target_scale);
        let den = pow10_int(s);
        lemma_pow10_pos(s);
        lemma_euclid_div_mod(num, den);
        if aligns_to(target_scale, m, s, c) { lemma_div_mod_unique(num, den, c, 0); }
    }

    #[doc = " Sign symmetry: negating the mantissa negates the exact aligned coefficient."]
    pub proof fn aligns_to_neg(target_scale: nat, m: int, s: nat, c: int)
        requires aligns_to(target_scale, m, s, c),
        ensures aligns_to(target_scale, -m, s, -c),
    { lemma_mul_alg(m, pow10_int(target_scale), 1); lemma_mul_alg(c, pow10_int(s), 1); }

    #[doc = " Canonical trailing-zero-stripped form preserves rational value"]
    #[doc = " (`m_norm / 10^s_norm == m / 10^s`, matching `ScaledProof.lean::value_preserved`)."]
    pub proof fn canonical_preserves_value(m: int, s: nat, m_norm: int, s_norm: nat)
        requires is_canonical(m, s, m_norm, s_norm),
        ensures m_norm * pow10_int(s) == m * pow10_int(s_norm),
    {
        let d: nat = (s - s_norm) as nat;
        assert(d + s_norm == s);
        lemma_pow10_add(d, s_norm);
        lemma_mul_alg(m_norm, pow10_int(d), pow10_int(s_norm));
    }

    proof fn lemma_canonical_not_lt(m: int, s: nat, m1: int, s1: nat, m2: int, s2: nat)
        requires is_canonical(m, s, m1, s1), is_canonical(m, s, m2, s2), s1 < s2,
        ensures false,
    {
        let d2: nat = (s - s2) as nat;
        let gap: nat = (s2 - s1) as nat;
        assert(gap >= 1 && s2 > 0 && gap + d2 == (s - s1) as nat);
        lemma_pow10_pos(d2);
        lemma_pow10_add(gap, d2);
        lemma_mul_alg(m1, pow10_int(gap), pow10_int(d2));
        lemma_mul_cancel_pos(m1 * pow10_int(gap), m2, pow10_int(d2));
        assert(pow10_int(gap) == 10 * pow10_int((gap - 1) as nat));
        lemma_mul_alg(m1, pow10_int((gap - 1) as nat), 1);
        lemma_div_mod_unique(m2, 10, m1 * pow10_int((gap - 1) as nat), 0);
    }

    #[doc = " Uniqueness of canonical trailing-zero normalization."]
    pub proof fn canonical_unique(m: int, s: nat, m1: int, s1: nat, m2: int, s2: nat)
        requires is_canonical(m, s, m1, s1), is_canonical(m, s, m2, s2),
        ensures m1 == m2, s1 == s2,
    {
        if s1 < s2 { lemma_canonical_not_lt(m, s, m1, s1, m2, s2); }
        else if s2 < s1 { lemma_canonical_not_lt(m, s, m2, s2, m1, s1); }
        lemma_pow10_pos((s - s1) as nat);
        lemma_mul_cancel_pos(m1, m2, pow10_int((s - s1) as nat));
    }

    proof fn lemma_not_divisible_when_scale_exceeds(
        target_scale: nat, m: int, s: nat, m_norm: int, s_norm: nat, z: int,
    )
        requires
            is_canonical(m, s, m_norm, s_norm),
            target_scale < s_norm,
            m * pow10_int(target_scale) == z * pow10_int(s),
        ensures false,
    {
        let d_strip: nat = (s - s_norm) as nat;
        let d_excess: nat = (s_norm - target_scale) as nat;
        assert(d_excess >= 1 && s_norm > 0 && d_strip + s_norm == s && target_scale + d_excess == s_norm);
        lemma_pow10_pos(d_strip);
        lemma_pow10_pos(target_scale);
        lemma_pow10_add(d_strip, s_norm);
        lemma_pow10_add(target_scale, d_excess);
        lemma_cancel_two_pos(
            m_norm, z, pow10_int(d_strip), pow10_int(target_scale), pow10_int(d_excess),
        );
        assert(pow10_int(d_excess) == 10 * pow10_int((d_excess - 1) as nat));
        lemma_mul_alg(z, pow10_int((d_excess - 1) as nat), 1);
        lemma_div_mod_unique(m_norm, 10, z * pow10_int((d_excess - 1) as nat), 0);
    }

    proof fn lemma_inexact_at_scale(target_scale: nat, m: int, s: nat, m_norm: int, s_norm: nat)
        requires is_canonical(m, s, m_norm, s_norm), target_scale < s_norm,
        ensures
            exact_coefficient(target_scale, m, s) is None,
            coefficient_spec(target_scale, m, s) is None,
            forall|c: int| #[trigger] aligns_to(target_scale, m, s, c) ==> false,
    {
        let num = m * pow10_int(target_scale);
        let den = pow10_int(s);
        lemma_pow10_pos(s);
        lemma_euclid_div_mod(num, den);
        if num % den == 0 {
            lemma_not_divisible_when_scale_exceeds(target_scale, m, s, m_norm, s_norm, num / den);
        }
        assert forall|c: int| #[trigger] aligns_to(target_scale, m, s, c) implies false by {
            lemma_not_divisible_when_scale_exceeds(target_scale, m, s, m_norm, s_norm, c);
        }
    }

    proof fn lemma_exact_at_scale(target_scale: nat, m: int, s: nat, m_norm: int, s_norm: nat)
        requires
            target_scale <= MAX_SCALED_SCALE as nat,
            is_canonical(m, s, m_norm, s_norm),
            s_norm <= target_scale,
        ensures
            aligns_to(target_scale, m, s, m_norm * pow10_int((target_scale - s_norm) as nat)),
            exact_coefficient(target_scale, m, s)
                == Some(m_norm * pow10_int((target_scale - s_norm) as nat)),
            coefficient_spec(target_scale, m, s)
                == if fits_i128(m_norm * pow10_int((target_scale - s_norm) as nat)) {
                    Some(m_norm * pow10_int((target_scale - s_norm) as nat))
                } else { None },
    {
        let d_strip: nat = (s - s_norm) as nat;
        let d_up: nat = (target_scale - s_norm) as nat;
        let c = m_norm * pow10_int(d_up);
        assert(d_strip + s_norm == s && d_up + s_norm == target_scale);
        lemma_pow10_pos(s);
        lemma_pow10_add(d_strip, s_norm);
        lemma_pow10_add(d_up, s_norm);
        lemma_align_identity(m_norm, pow10_int(d_strip), pow10_int(d_up), pow10_int(s_norm));
        exact_coefficient_iff_aligns_to(target_scale, m, s, c);
    }

    #[doc = " Concrete boundary and non-vacuity witnesses across 96-bit decimal fit,"]
    #[doc = " trailing-zero normalization, exact alignment, scale refusal, and `i128` overflow."]
    proof fn alignment_boundary_witnesses()
        ensures
            store_decimal(MAX_DECIMAL_MANTISSA as int, 28) == Some((MAX_DECIMAL_MANTISSA as int, 28nat))
                && store_decimal(MIN_DECIMAL_MANTISSA as int, 28) == Some((MIN_DECIMAL_MANTISSA as int, 28nat)),
            store_decimal(MAX_DECIMAL_MANTISSA as int + 1, 0) is None
                && store_decimal(MIN_DECIMAL_MANTISSA as int - 1, 0) is None
                && store_decimal(0, 29) is None,
            coefficient_spec(19, 0, 0) is None && coefficient_spec(18, 0, 28) == Some(0int),
            coefficient_spec(2, 12500, 4) == Some(125int) && coefficient_spec(1, 12500, 4) is None,
            coefficient_spec(18, MAX_DECIMAL_MANTISSA as int, 0) is None,
            coefficient_spec(0, i128::MIN as int, 0) == Some(i128::MIN as int)
                && coefficient_spec(1, i128::MIN as int, 0) is None,
    {
        lemma_pow2_96(); lemma_pow10_powers();
        store_decimal_implies_fits_i128(MAX_DECIMAL_MANTISSA as int, 28);
        lemma_mul_alg(0, pow10_int(28), 1); lemma_mul_alg(0, pow10_int(18), 1);
        assert(is_canonical(0, 28, 0, 0)); lemma_exact_at_scale(18, 0, 28, 0, 0);
        assert(is_canonical(12500, 4, 125, 2));
        lemma_exact_at_scale(2, 12500, 4, 125, 2); lemma_inexact_at_scale(1, 12500, 4, 125, 2);
        aligns_to_unique(2, 12500, 4, 125, 125); aligns_to_neg(2, 12500, 4, 125);
        canonical_preserves_value(12500, 4, 125, 2); canonical_unique(12500, 4, 125, 2, 125, 2);
        assert(is_canonical(MAX_DECIMAL_MANTISSA as int, 0, MAX_DECIMAL_MANTISSA as int, 0));
        lemma_exact_at_scale(18, MAX_DECIMAL_MANTISSA as int, 0, MAX_DECIMAL_MANTISSA as int, 0);
        assert(MAX_DECIMAL_MANTISSA as int == 79228162514264337593543950335int);
        assert(i128::MAX as int == 170141183460469231731687303715884105727int);
        assert(
            79228162514264337593543950335int * 1000000000000000000int
                > 170141183460469231731687303715884105727int
        ) by (nonlinear_arith);
        assert(is_canonical(i128::MIN as int, 0, i128::MIN as int, 0));
        lemma_exact_at_scale(0, i128::MIN as int, 0, i128::MIN as int, 0);
        lemma_exact_at_scale(1, i128::MIN as int, 0, i128::MIN as int, 0);
    }
}

#[allow(
    clippy::as_conversions,
    clippy::cast_sign_loss,
    clippy::arithmetic_side_effects,
    reason = "i128::MIN has a dedicated unsigned branch; all other absolute values fit in i128"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r as int == abs_int(value as int)))]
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
    reason = "caller ensures divisor_mag > 0; unsigned division and remainder cannot overflow"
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
    proof! { lemma_euclid_div_mod(dividend_mag as int, divisor_mag as int); }
    (quotient, remainder)
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "caller ensures lhs >= rhs; unsigned u8 subtraction cannot underflow"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires lhs >= rhs,
    ensures r as int == lhs as int - rhs as int,
))]
const fn sub_u8(lhs: u8, rhs: u8) -> u8 {
    lhs - rhs
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "caller verifies product fits in u128"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires (a as int) * (b as int) <= u128::MAX as int,
    ensures r as int == (a as int) * (b as int),
))]
const fn mul_mag_bounded(a: u128, b: u128) -> u128 {
    a * b
}

#[allow(
    clippy::as_conversions,
    clippy::cast_possible_wrap,
    clippy::arithmetic_side_effects,
    reason = "caller ensures signed_value(magnitude, negative) fits in i128"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires fits_i128(signed_value(magnitude as int, negative)),
    ensures r as int == signed_value(magnitude as int, negative),
))]
const fn to_signed_exact(magnitude: u128, negative: bool) -> i128 {
    if negative && magnitude == MIN_MAGNITUDE {
        return i128::MIN;
    }
    let signed: i128 = magnitude as i128;
    if negative { -signed } else { signed }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires exp < 10,
    ensures r as int == pow10_int(exp as nat) && r >= 1,
))]
const fn pow10_ones(exp: u8) -> u128 {
    #[cfg(verus_keep_ghost)]
    proof! { lemma_pow10_powers(); }
    match exp {
        0_u8 => 1_u128,
        1_u8 => 10_u128,
        2_u8 => 100_u128,
        3_u8 => 1_000_u128,
        4_u8 => 10_000_u128,
        5_u8 => 100_000_u128,
        6_u8 => 1_000_000_u128,
        7_u8 => 10_000_000_u128,
        8_u8 => 100_000_000_u128,
        9_u8..=u8::MAX => 1_000_000_000_u128,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires tens <= 3,
    ensures r as int == pow10_int((10 * (tens as int)) as nat) && r >= 1,
))]
const fn pow10_tens(tens: u8) -> u128 {
    #[cfg(verus_keep_ghost)]
    proof! { lemma_pow10_powers(); }
    match tens {
        0_u8 => 1_u128,
        1_u8 => 10_000_000_000_u128,
        2_u8 => 100_000_000_000_000_000_000_u128,
        3_u8..=u8::MAX => 1_000_000_000_000_000_000_000_000_000_000_u128,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires
        mag > 0,
        places >= 1,
        factor as int == pow10_int(places as nat),
        (scale as int) < 2 * (places as int)
            || (mag as int) % pow10_int((2 * (places as int)) as nat) != 0,
    ensures
        r.0 > 0 && r.0 <= mag && r.1 <= scale,
        (r.0 as int) * pow10_int((scale - r.1) as nat) == mag as int,
        (r.1 as int) < (places as int) || (r.0 as int) % pow10_int(places as nat) != 0,
))]
const fn strip_pow10_mag(mag: u128, scale: u8, places: u8, factor: u128) -> (u128, u8) {
    #[cfg(verus_keep_ghost)]
    proof! { lemma_pow10_pos(places as nat); }
    let (quotient, remainder) = div_rem_mag(mag, factor);
    if scale >= places && remainder == 0_u128 {
        let next_scale: u8 = sub_u8(scale, places);
        #[cfg(verus_keep_ghost)]
        proof! {
            lemma_strip_step(mag as int, scale as nat, places as nat, quotient as int);
            assert((scale - next_scale) as nat == places as nat);
            assert(mag as int == (quotient as int) * (factor as int));
            assert((quotient as int) * pow10_int((scale - next_scale) as nat) == mag as int);
        }
        (quotient, next_scale)
    } else {
        #[cfg(verus_keep_ghost)]
        proof! {
            assert((scale - scale) as nat == 0nat);
            assert(pow10_int(0) == 1);
            lemma_mul_alg(mag as int, 1, 1);
            assert((mag as int) * pow10_int((scale - scale) as nat) == mag as int);
        }
        (mag, scale)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires factor > 0,
    ensures
        r is Some <==> fits_i128((mantissa as int) * (factor as int)),
        r matches Some(v) ==> v as int == (mantissa as int) * (factor as int),
))]
const fn checked_mul_pos(mantissa: i128, factor: u128) -> Option<i128> {
    let mag: u128 = unsigned_abs(mantissa);
    let negative: bool = mantissa < 0_i128;
    let limit: u128 = if negative {
        MIN_MAGNITUDE
    } else {
        MAX_MAGNITUDE
    };
    let (max_mag, _) = div_rem_mag(limit, factor);
    if mag > max_mag {
        #[cfg(verus_keep_ghost)]
        proof! {
            let limit_rem: int = (limit as int) % (factor as int);
            lemma_mul_gt_limit(mag as int, factor as int, limit as int, max_mag as int, limit_rem);
        }
        return None;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        let limit_rem: int = (limit as int) % (factor as int);
        lemma_mul_le_limit(mag as int, factor as int, limit as int, max_mag as int, limit_rem);
    }
    Some(to_signed_exact(mul_mag_bounded(mag, factor), negative))
}

#[doc = " Exact power `10^exp` in signed 128-bit range (`0..=38`), or `None` past `38`."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("pow10_correct")]
    r is Some <==> exp <= MAX_POW10_EXP,
    r is Some <==> fits_i128(pow10_int(exp as nat)),
    r matches Some(p) ==> p as int == pow10_int(exp as nat) && p >= 1,
))]
pub const fn pow10(exp: u8) -> Option<i128> {
    if exp > MAX_POW10_EXP {
        #[cfg(verus_keep_ghost)]
        proof! { lemma_pow10_overflow(exp as nat); }
        return None;
    }
    let (tens, ones) = if exp >= 30_u8 {
        (3_u8, sub_u8(exp, 30_u8))
    } else if exp >= 20_u8 {
        (2_u8, sub_u8(exp, 20_u8))
    } else if exp >= 10_u8 {
        (1_u8, sub_u8(exp, 10_u8))
    } else {
        (0_u8, exp)
    };
    let hi: u128 = pow10_tens(tens);
    let lo: u128 = pow10_ones(ones);
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_pow10_add((10 * (tens as int)) as nat, ones as nat);
        lemma_pow10_powers();
        lemma_pow10_pos(exp as nat);
        lemma_pow10_mono(exp as nat, 38);
    }
    Some(to_signed_exact(mul_mag_bounded(hi, lo), false))
}

#[doc = " Strip trailing fractional zeros from `(mantissa, scale)`; zero becomes `(0, 0)`."]
#[doc = ""]
#[doc = " Exact over all `(i128, u8)` inputs, preserving both rational value and"]
#[doc = " 96-bit decimal fit."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("normalize_parts_correct")]
    is_canonical(mantissa as int, scale as nat, r.0 as int, r.1 as nat),
    r.1 <= scale,
    (r.0 as int) * pow10_int((scale - r.1) as nat) == mantissa as int,
    r.1 > 0 ==> (r.0 as int) % 10 != 0,
    (mantissa == 0) <==> (r.0 == 0),
    mantissa == 0 ==> r.1 == 0,
    abs_int(r.0 as int) <= abs_int(mantissa as int),
    fits_decimal(mantissa as int, scale as nat) ==> fits_decimal(r.0 as int, r.1 as nat),
))]
pub const fn normalize_parts(mantissa: i128, scale: u8) -> (i128, u8) {
    if mantissa == 0_i128 {
        #[cfg(verus_keep_ghost)]
        proof! {
            lemma_pow10_pos(scale as nat);
            lemma_mul_alg(0, pow10_int(scale as nat), 1);
        }
        return (0_i128, 0_u8);
    }
    let negative: bool = mantissa < 0_i128;
    let m0: u128 = unsigned_abs(mantissa);
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_pow10_powers();
        lemma_nonzero_not_div_pow10_64(m0 as int);
    }
    let (m1, s1) = strip_pow10_mag(
        m0,
        scale,
        32_u8,
        100_000_000_000_000_000_000_000_000_000_000_u128,
    );
    let (m2, s2) = strip_pow10_mag(m1, s1, 16_u8, 10_000_000_000_000_000_u128);
    let (m3, s3) = strip_pow10_mag(m2, s2, 8_u8, 100_000_000_u128);
    let (m4, s4) = strip_pow10_mag(m3, s3, 4_u8, 10_000_u128);
    let (m5, s5) = strip_pow10_mag(m4, s4, 2_u8, 100_u128);
    let (m6, s6) = strip_pow10_mag(m5, s5, 1_u8, 10_u128);
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_scale_chain(m2 as int, s2 as nat, m1 as int, s1 as nat, m0 as int, scale as nat);
        lemma_scale_chain(m3 as int, s3 as nat, m2 as int, s2 as nat, m0 as int, scale as nat);
        lemma_scale_chain(m4 as int, s4 as nat, m3 as int, s3 as nat, m0 as int, scale as nat);
        lemma_scale_chain(m5 as int, s5 as nat, m4 as int, s4 as nat, m0 as int, scale as nat);
        lemma_scale_chain(m6 as int, s6 as nat, m5 as int, s5 as nat, m0 as int, scale as nat);
    }
    let norm_mantissa: i128 = to_signed_exact(m6, negative);
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_mul_alg(m6 as int, pow10_int((scale - s6) as nat), 1);
        lemma_divisible_sign(norm_mantissa as int, m6 as int, 10);
    }
    (norm_mantissa, s6)
}

#[doc = " Check that `(coefficient, scale)` fits in the 96-bit decimal representation"]
#[doc = " (`scale <= 28` and `-2^96 < coefficient < 2^96`), satisfying"]
#[doc = " `to_decimal_correct`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`AlignmentRefusal::DecimalRange`] when `scale > 28` or"]
#[doc = " `|coefficient| >= 2^96`."]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("to_decimal_correct")]
    project_decimal(r) == store_decimal(coefficient as int, scale as nat),
    r matches Ok(parts) ==> parts.mantissa == coefficient
        && parts.scale == scale
        && fits_decimal(parts.mantissa as int, parts.scale as nat),
    (r == Err(AlignmentRefusal::DecimalRange))
        <==> !fits_decimal(coefficient as int, scale as nat),
    r != Err(AlignmentRefusal::OutsideDeclaredScale),
    r != Err(AlignmentRefusal::ScaledCoefficientOverflow),
))]
pub const fn to_decimal(coefficient: i128, scale: u8) -> Result<DecimalParts, AlignmentRefusal> {
    #[cfg(verus_keep_ghost)]
    proof! { lemma_pow2_96(); }
    if scale > MAX_DECIMAL_SCALE {
        return Err(AlignmentRefusal::DecimalRange);
    }
    if coefficient < MIN_DECIMAL_MANTISSA {
        return Err(AlignmentRefusal::DecimalRange);
    }
    if coefficient > MAX_DECIMAL_MANTISSA {
        return Err(AlignmentRefusal::DecimalRange);
    }
    Ok(DecimalParts {
        mantissa: coefficient,
        scale,
    })
}

#[doc = " `FOLD-SCALED`: exact signed 128-bit integer coefficient of"]
#[doc = " `mantissa / 10^scale` at declared `target_scale <= 18`, satisfying"]
#[doc = " `coefficient_correct`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`AlignmentRefusal::OutsideDeclaredScale`] when `target_scale > 18`"]
#[doc = " or when the trailing-zero-normalized value has more fractional digits than"]
#[doc = " `target_scale`, and [`AlignmentRefusal::ScaledCoefficientOverflow`] when the"]
#[doc = " exact aligned coefficient overflows `i128`."]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("coefficient_correct")]
    project_coefficient(r) == coefficient_spec(target_scale as nat, mantissa as int, scale as nat),
    r matches Ok(c) ==> aligns_to(target_scale as nat, mantissa as int, scale as nat, c as int),
    (r == Err(AlignmentRefusal::OutsideDeclaredScale))
        <==> (target_scale > MAX_SCALED_SCALE
            || exact_coefficient(target_scale as nat, mantissa as int, scale as nat) is None),
    (r == Err(AlignmentRefusal::ScaledCoefficientOverflow))
        <==> (exact_coefficient(target_scale as nat, mantissa as int, scale as nat) is Some
            && coefficient_spec(target_scale as nat, mantissa as int, scale as nat) is None),
    r != Err(AlignmentRefusal::DecimalRange),
))]
pub const fn coefficient(
    target_scale: u8,
    mantissa: i128,
    scale: u8,
) -> Result<i128, AlignmentRefusal> {
    let (norm_mantissa, norm_scale) = normalize_parts(mantissa, scale);
    if target_scale > MAX_SCALED_SCALE {
        return Err(AlignmentRefusal::OutsideDeclaredScale);
    }
    if target_scale < norm_scale {
        #[cfg(verus_keep_ghost)]
        proof! {
            lemma_inexact_at_scale(
                target_scale as nat, mantissa as int, scale as nat,
                norm_mantissa as int, norm_scale as nat,
            );
        }
        return Err(AlignmentRefusal::OutsideDeclaredScale);
    }
    let places: u8 = sub_u8(target_scale, norm_scale);
    let Some(factor_i128) = pow10(places) else {
        return Err(AlignmentRefusal::ScaledCoefficientOverflow);
    };
    let factor: u128 = unsigned_abs(factor_i128);
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_exact_at_scale(
            target_scale as nat, mantissa as int, scale as nat,
            norm_mantissa as int, norm_scale as nat,
        );
    }
    match checked_mul_pos(norm_mantissa, factor) {
        Some(aligned) => Ok(aligned),
        None => Err(AlignmentRefusal::ScaledCoefficientOverflow),
    }
}
