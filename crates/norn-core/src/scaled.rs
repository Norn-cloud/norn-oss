#![doc = " FOLD-SCALED / VAL-ROUND / VAL-EXACT-1: checked scaled-integer arithmetic"]
#![doc = " over [`Dec`] for declared numeric profiles."]
#![doc = ""]
#![doc = " Ported from `vendor/zen/core/expression/src/scaled.rs` (part of the"]
#![doc = " vendored `GoRules` ZEN profile, MIT-licensed, Copyright 2023 `GoRules.io`;"]
#![doc = " see `vendor/zen/LICENSE` and `NOTICE`), preserving the exact ten"]
#![doc = " scaled-arithmetic claims over Ring-0 [`Dec`] values without altering"]
#![doc = " ordinary Core arithmetic, delegating rounding-site and exact result-scale"]
#![doc = " policy to [`crate::scaled_policy`], and delegating signed quotient"]
#![doc = " quantization to [`crate::scaled_quotient::rounded_quotient`]."]

use std::cmp::Ordering;
use std::fmt;

pub use norn_ir::Rounding;
pub use norn_ir::v2::core::{MAX_SCALED_SCALE, ScaledOp};

use crate::Dec;
use crate::scaled_alignment::{self, AlignmentRefusal};
pub use crate::scaled_alignment::{normalize_parts, pow10};
use crate::scaled_policy::{
    self, ExactScaleOp, ExactScaleRefusal, RoundingSite, RoundingSiteRefusal,
};
pub use crate::scaled_quotient::QuotientRefusal;
use crate::scaled_quotient::{self, Rounding as QuotientRounding};

const _: () = {
    assert!(scaled_policy::MAX_SCALED_SCALE == MAX_SCALED_SCALE);
    assert!(scaled_alignment::MAX_SCALED_SCALE == MAX_SCALED_SCALE);
    let over_max = MAX_SCALED_SCALE.saturating_add(1);
    assert!(over_max > MAX_SCALED_SCALE);
    assert!(matches!(
        scaled_policy::exact_result_scale(ExactScaleOp::Add, MAX_SCALED_SCALE, 0),
        Ok(MAX_SCALED_SCALE)
    ));
    assert!(matches!(
        scaled_policy::exact_result_scale(ExactScaleOp::Add, over_max, 0),
        Err(ExactScaleRefusal::ExactScaleExceeded)
    ));
    assert!(matches!(
        scaled_policy::rounding_site(MAX_SCALED_SCALE, Some(Rounding::Refuse), None, true),
        Ok(Some(RoundingSite {
            scale: MAX_SCALED_SCALE,
            rounding: Rounding::Refuse,
        }))
    ));
    assert!(matches!(
        scaled_policy::rounding_site(over_max, Some(Rounding::Refuse), None, true),
        Err(RoundingSiteRefusal::InvalidSiteScale)
    ));
};

const fn exact_scale_op(op: ScaledOp) -> ExactScaleOp {
    match op {
        ScaledOp::Add => ExactScaleOp::Add,
        ScaledOp::Subtract => ExactScaleOp::Subtract,
        ScaledOp::Multiply => ExactScaleOp::Multiply,
        ScaledOp::Divide => ExactScaleOp::Divide,
    }
}

const fn from_rounding_site_refusal(refusal: RoundingSiteRefusal) -> ScaledRefusal {
    match refusal {
        RoundingSiteRefusal::RoundingUndeclared => ScaledRefusal::RoundingUndeclared,
        RoundingSiteRefusal::InvalidSiteScale => ScaledRefusal::InvalidSiteScale,
    }
}

const fn from_alignment_refusal(refusal: AlignmentRefusal) -> ScaledRefusal {
    match refusal {
        AlignmentRefusal::OutsideDeclaredScale => ScaledRefusal::OutsideDeclaredScale,
        AlignmentRefusal::ScaledCoefficientOverflow => ScaledRefusal::ScaledCoefficientOverflow,
        AlignmentRefusal::DecimalRange => ScaledRefusal::DecimalRange,
    }
}

const fn from_exact_scale_refusal(refusal: ExactScaleRefusal) -> ScaledRefusal {
    match refusal {
        ExactScaleRefusal::ExactScaleOverflow => ScaledRefusal::ExactScaleOverflow,
        ExactScaleRefusal::ExactScaleExceeded => ScaledRefusal::ExactScaleExceeded,
        ExactScaleRefusal::NeedsRoundingSite => ScaledRefusal::NeedsRoundingSite,
    }
}

#[doc = " FOLD-SCALED: why the scaled-arithmetic core refuses."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScaledRefusal {
    RoundingUndeclared,
    InvalidSiteScale,
    ExactScaleOverflow,
    ExactScaleExceeded,
    NeedsRoundingSite,
    UnsupportedExactOperation,
    ExactCoefficientOverflow,
    DecimalRange,
    OutsideDeclaredScale,
    ScaledCoefficientOverflow,
    DivisionScaleOverflow,
    DividendOverflow,
    DivisorOverflow,
    ProductOverflow,
    UnsupportedScaledOperation,
    Quotient(QuotientRefusal),
}

impl ScaledRefusal {
    #[doc = " Stable refusal message matching the original scaled-arithmetic profile."]
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::RoundingUndeclared => "rounding must be declared",
            Self::InvalidSiteScale => "invalid exact site scale",
            Self::ExactScaleOverflow => "exact result scale overflow",
            Self::ExactScaleExceeded => "exact result scale exceeds 18",
            Self::NeedsRoundingSite => "operation requires a declared result scale and rounding",
            Self::UnsupportedExactOperation => "unsupported exact operation",
            Self::ExactCoefficientOverflow => "exact coefficient overflow",
            Self::DecimalRange => "number exceeds the exact decimal range",
            Self::OutsideDeclaredScale => "number is outside the declared exact scale",
            Self::ScaledCoefficientOverflow => "scaled coefficient overflow",
            Self::DivisionScaleOverflow => "division scale overflow",
            Self::DividendOverflow => "dividend overflow",
            Self::DivisorOverflow => "divisor overflow",
            Self::ProductOverflow => "product overflow",
            Self::UnsupportedScaledOperation => "unsupported scaled operation",
            Self::Quotient(refusal) => refusal.message(),
        }
    }
}

impl From<QuotientRefusal> for ScaledRefusal {
    fn from(refusal: QuotientRefusal) -> Self {
        Self::Quotient(refusal)
    }
}

impl From<ScaledRefusal> for &'static str {
    fn from(refusal: ScaledRefusal) -> Self {
        refusal.message()
    }
}

impl fmt::Display for ScaledRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ScaledRefusal {}

#[doc = " Declared numeric profile combining a target decimal scale and rounding mode."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScaledArithmetic {
    pub scale: u8,
    pub rounding: Rounding,
}

impl ScaledArithmetic {
    #[doc = " Construct a scaled-arithmetic profile site."]
    #[must_use]
    pub const fn new(scale: u8, rounding: Rounding) -> Self {
        Self { scale, rounding }
    }

    #[doc = " VAL-ROUND: explicit modes override inherited sites; absent modes never round."]
    pub const fn rounding_site(
        scale: u8,
        mode: Option<Rounding>,
        inherited: Option<Self>,
        exact: bool,
    ) -> Result<Option<Self>, ScaledRefusal> {
        rounding_site(scale, mode, inherited, exact)
    }

    #[doc = " VAL-EXACT-1: exact operations derive their scale without a rounding site."]
    pub const fn exact_result_scale(op: ScaledOp, a: u8, b: u8) -> Result<u8, ScaledRefusal> {
        exact_result_scale(op, a, b)
    }

    #[doc = " VAL-EXACT-1: checked addition, subtraction and multiplication never round."]
    pub fn exact_binary(op: ScaledOp, a: Dec, b: Dec) -> Result<Dec, ScaledRefusal> {
        exact_binary(op, a, b)
    }

    #[doc = " VAL-EXACT-1: compare after checked exact scale alignment."]
    pub fn exact_compare(a: Dec, b: Dec) -> Result<Ordering, ScaledRefusal> {
        exact_compare(a, b)
    }

    #[doc = " FOLD-SCALED: exact integer coefficient of `value` at `self.scale`."]
    pub const fn coefficient(self, value: Dec) -> Result<i128, ScaledRefusal> {
        coefficient(self.scale, value)
    }

    #[doc = " FOLD-RESCALE / VAL-ROUND: quantize `value` at `self.scale` by `self.rounding`."]
    pub fn rescale(self, value: Dec) -> Result<Dec, ScaledRefusal> {
        rescale(value, self.scale, self.rounding)
    }

    #[doc = " VAL-ROUND: divide exact operands directly into this rounding site."]
    pub fn divide(self, a: Dec, b: Dec) -> Result<Dec, ScaledRefusal> {
        divide(a, b, self.scale, self.rounding)
    }

    #[doc = " FOLD-SCALED: evaluate one scaled operation at this profile site."]
    pub fn binary(self, op: ScaledOp, a: Dec, b: Dec) -> Result<Dec, ScaledRefusal> {
        binary(op, a, b, self.scale, self.rounding)
    }

    #[doc = " FOLD-ARITHMETIC: the declared rounding of an exact signed quotient."]
    pub const fn quotient(
        self,
        numerator: i128,
        denominator: i128,
    ) -> Result<i128, QuotientRefusal> {
        rounded_quotient(self.rounding, numerator, denominator)
    }
}

#[doc = " Strip trailing fractional zeros from `value`; zero becomes mantissa `0` at scale `0`."]
#[must_use]
pub fn normalize(value: Dec) -> Dec {
    let (mantissa, scale) = normalize_parts(value.mantissa(), value.scale());
    Dec::new(mantissa, scale).unwrap_or(value)
}

#[doc = " VAL-ROUND: explicit modes override inherited sites; absent modes never round,"]
#[doc = " delegating to [`crate::scaled_policy::rounding_site`]."]
pub const fn rounding_site(
    scale: u8,
    mode: Option<Rounding>,
    inherited: Option<ScaledArithmetic>,
    exact: bool,
) -> Result<Option<ScaledArithmetic>, ScaledRefusal> {
    let inherited_site = match inherited {
        Some(site) => Some(RoundingSite {
            scale: site.scale,
            rounding: site.rounding,
        }),
        None => None,
    };
    match scaled_policy::rounding_site(scale, mode, inherited_site, exact) {
        Ok(Some(site)) => Ok(Some(ScaledArithmetic {
            scale: site.scale,
            rounding: site.rounding,
        })),
        Ok(None) => Ok(None),
        Err(refusal) => Err(from_rounding_site_refusal(refusal)),
    }
}

#[doc = " VAL-EXACT-1: exact operations derive their scale without a rounding site,"]
#[doc = " delegating to [`crate::scaled_policy::exact_result_scale`]."]
pub const fn exact_result_scale(op: ScaledOp, a: u8, b: u8) -> Result<u8, ScaledRefusal> {
    match scaled_policy::exact_result_scale(exact_scale_op(op), a, b) {
        Ok(scale) => Ok(scale),
        Err(refusal) => Err(from_exact_scale_refusal(refusal)),
    }
}

#[doc = " An exact coefficient at a scale as a [`Dec`], or a range refusal when"]
#[doc = " `scale > 28` or `|coefficient| >= 2^96`."]
pub fn to_decimal(coefficient: i128, scale: u8) -> Result<Dec, ScaledRefusal> {
    scaled_alignment::to_decimal(coefficient, scale)
        .and_then(Dec::try_from)
        .map_err(from_alignment_refusal)
}

#[doc = " FOLD-SCALED: a value's exact integer coefficient at a declared scale."]
pub const fn coefficient(scale: u8, value: Dec) -> Result<i128, ScaledRefusal> {
    match scaled_alignment::coefficient(scale, value.mantissa(), value.scale()) {
        Ok(aligned) => Ok(aligned),
        Err(refusal) => Err(from_alignment_refusal(refusal)),
    }
}

#[doc = " VAL-EXACT-1: checked addition, subtraction and multiplication never round."]
pub fn exact_binary(op: ScaledOp, a: Dec, b: Dec) -> Result<Dec, ScaledRefusal> {
    let scale = exact_result_scale(op, a.scale(), b.scale())?;
    let result = match op {
        ScaledOp::Multiply => a.mantissa().checked_mul(b.mantissa()),
        ScaledOp::Add => coefficient(scale, a)?.checked_add(coefficient(scale, b)?),
        ScaledOp::Subtract => coefficient(scale, a)?.checked_sub(coefficient(scale, b)?),
        ScaledOp::Divide => return Err(ScaledRefusal::UnsupportedExactOperation),
    }
    .ok_or(ScaledRefusal::ExactCoefficientOverflow)?;
    to_decimal(result, scale)
}

#[doc = " VAL-EXACT-1: compare after checked exact scale alignment."]
pub fn exact_compare(a: Dec, b: Dec) -> Result<Ordering, ScaledRefusal> {
    let scale = exact_result_scale(ScaledOp::Add, a.scale(), b.scale())?;
    Ok(coefficient(scale, a)?.cmp(&coefficient(scale, b)?))
}

#[doc = " FOLD-RESCALE / VAL-ROUND: quantize at an explicit result-scale site."]
#[doc = " Higher source precision is accepted here; inexact results obey `rounding`."]
#[doc = " Invalid target scales and intermediate or exact-decimal overflow refuse."]
pub fn rescale(value: Dec, scale: u8, rounding: Rounding) -> Result<Dec, ScaledRefusal> {
    if scale > MAX_SCALED_SCALE {
        return Err(ScaledRefusal::OutsideDeclaredScale);
    }
    let (mantissa, norm_scale) = normalize_parts(value.mantissa(), value.scale());
    let scaled_coeff = if let Some(up) = scale.checked_sub(norm_scale) {
        let factor = pow10(up).ok_or(ScaledRefusal::ScaledCoefficientOverflow)?;
        mantissa
            .checked_mul(factor)
            .ok_or(ScaledRefusal::ScaledCoefficientOverflow)?
    } else {
        let drop = norm_scale
            .checked_sub(scale)
            .ok_or(ScaledRefusal::ScaledCoefficientOverflow)?;
        let divisor = pow10(drop).ok_or(ScaledRefusal::ScaledCoefficientOverflow)?;
        rounded_quotient(rounding, mantissa, divisor)?
    };
    to_decimal(scaled_coeff, scale)
}

#[doc = " VAL-ROUND: divide exact operands directly into a declared rounding site."]
pub fn divide(a: Dec, b: Dec, scale: u8, rounding: Rounding) -> Result<Dec, ScaledRefusal> {
    exact_result_scale(ScaledOp::Add, a.scale(), b.scale())?;
    if scale > MAX_SCALED_SCALE {
        return Err(ScaledRefusal::OutsideDeclaredScale);
    }
    let exponent = i64::from(scale)
        .checked_add(i64::from(b.scale()))
        .and_then(|sum| sum.checked_sub(i64::from(a.scale())))
        .ok_or(ScaledRefusal::DivisionScaleOverflow)?;
    let Ok(places) = u8::try_from(exponent.unsigned_abs()) else {
        return Err(ScaledRefusal::DivisionScaleOverflow);
    };
    let factor = pow10(places).ok_or(ScaledRefusal::DivisionScaleOverflow)?;
    let (numerator, denominator) = if exponent >= 0 {
        (
            a.mantissa()
                .checked_mul(factor)
                .ok_or(ScaledRefusal::DividendOverflow)?,
            b.mantissa(),
        )
    } else {
        (
            a.mantissa(),
            b.mantissa()
                .checked_mul(factor)
                .ok_or(ScaledRefusal::DivisorOverflow)?,
        )
    };
    let quotient = rounded_quotient(rounding, numerator, denominator)?;
    to_decimal(quotient, scale)
}

#[doc = " FOLD-SCALED: one scaled operation on exact operands at the declared scale."]
pub fn binary(
    op: ScaledOp,
    a: Dec,
    b: Dec,
    scale: u8,
    rounding: Rounding,
) -> Result<Dec, ScaledRefusal> {
    let left = coefficient(scale, a)?;
    let right = coefficient(scale, b)?;
    let factor = pow10(scale).ok_or(ScaledRefusal::OutsideDeclaredScale)?;
    let checked = match op {
        ScaledOp::Add => left
            .checked_add(right)
            .ok_or(ScaledRefusal::ScaledCoefficientOverflow)?,
        ScaledOp::Subtract => left
            .checked_sub(right)
            .ok_or(ScaledRefusal::ScaledCoefficientOverflow)?,
        ScaledOp::Multiply => {
            let product = left
                .checked_mul(right)
                .ok_or(ScaledRefusal::ProductOverflow)?;
            rounded_quotient(rounding, product, factor)?
        }
        ScaledOp::Divide => {
            let dividend = left
                .checked_mul(factor)
                .ok_or(ScaledRefusal::DividendOverflow)?;
            rounded_quotient(rounding, dividend, right)?
        }
    };
    to_decimal(checked, scale)
}

#[doc = " FOLD-ARITHMETIC: exact signed quotient quantized under `rounding`,"]
#[doc = " delegating to [`crate::scaled_quotient::rounded_quotient`]."]
pub const fn rounded_quotient(
    rounding: Rounding,
    numerator: i128,
    denominator: i128,
) -> Result<i128, QuotientRefusal> {
    scaled_quotient::rounded_quotient(QuotientRounding::from_ir(rounding), numerator, denominator)
}
