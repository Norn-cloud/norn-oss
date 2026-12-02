//! FOLD-SCALED: checked scaled-integer arithmetic for the declared numeric profile.
use rust_decimal::Decimal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    Refuse,
    TowardZero,
    HalfEven,
    HalfAwayFromZero,
    Floor,
}

#[derive(Debug, Clone, Copy)]
pub struct ScaledArithmetic {
    pub scale: u32,
    pub rounding: Rounding,
}

/// FOLD-ARITHMETIC: why an exact signed quotient refuses. Typed so the rounding
/// core extracts to Lean; callers still receive the same messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuotientRefusal {
    DivisorOrOverflow,
    RemainderOverflow,
    Inexact,
    RoundingOverflow,
}

impl From<QuotientRefusal> for &'static str {
    fn from(refusal: QuotientRefusal) -> Self {
        match refusal {
            QuotientRefusal::DivisorOrOverflow => "zero divisor or quotient overflow",
            QuotientRefusal::RemainderOverflow => "remainder overflow",
            QuotientRefusal::Inexact => "inexact result refused",
            QuotientRefusal::RoundingOverflow => "rounding overflow",
        }
    }
}

/// FOLD-SCALED: why the scaled-arithmetic core refuses. Typed so the core
/// extracts to Lean; the public API still returns the same messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScaledRefusal {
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

impl From<QuotientRefusal> for ScaledRefusal {
    fn from(refusal: QuotientRefusal) -> Self {
        Self::Quotient(refusal)
    }
}

impl From<ScaledRefusal> for &'static str {
    fn from(refusal: ScaledRefusal) -> Self {
        match refusal {
            ScaledRefusal::RoundingUndeclared => "rounding must be declared",
            ScaledRefusal::InvalidSiteScale => "invalid exact site scale",
            ScaledRefusal::ExactScaleOverflow => "exact result scale overflow",
            ScaledRefusal::ExactScaleExceeded => "exact result scale exceeds 18",
            ScaledRefusal::NeedsRoundingSite => {
                "operation requires a declared result scale and rounding"
            }
            ScaledRefusal::UnsupportedExactOperation => "unsupported exact operation",
            ScaledRefusal::ExactCoefficientOverflow => "exact coefficient overflow",
            ScaledRefusal::DecimalRange => "number exceeds the exact decimal range",
            ScaledRefusal::OutsideDeclaredScale => "number is outside the declared exact scale",
            ScaledRefusal::ScaledCoefficientOverflow => "scaled coefficient overflow",
            ScaledRefusal::DivisionScaleOverflow => "division scale overflow",
            ScaledRefusal::DividendOverflow => "dividend overflow",
            ScaledRefusal::DivisorOverflow => "divisor overflow",
            ScaledRefusal::ProductOverflow => "product overflow",
            ScaledRefusal::UnsupportedScaledOperation => "unsupported scaled operation",
            ScaledRefusal::Quotient(refusal) => refusal.into(),
        }
    }
}

/// The arithmetic opcode a scaled operation names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArithmeticOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Other,
}

impl ArithmeticOp {
    fn parse(op: &str) -> Self {
        match op {
            "Add" => Self::Add,
            "Subtract" => Self::Subtract,
            "Multiply" => Self::Multiply,
            "Divide" => Self::Divide,
            _ => Self::Other,
        }
    }
}

impl ScaledArithmetic {
    /// VAL-ROUND: explicit modes override inherited sites; absent modes never round.
    pub fn rounding_site(
        scale: u32,
        mode: Option<Rounding>,
        inherited: Option<Self>,
        exact: bool,
    ) -> Result<Option<Self>, &'static str> {
        rounding_site(scale, mode, inherited, exact).map_err(Into::into)
    }

    /// VAL-EXACT-1: exact operations derive their scale without a rounding site.
    pub fn exact_result_scale(op: &str, a: u32, b: u32) -> Result<u32, &'static str> {
        exact_result_scale(ArithmeticOp::parse(op), a, b).map_err(Into::into)
    }

    /// VAL-EXACT-1: checked addition, subtraction and multiplication never round.
    pub fn exact_binary(op: &str, a: Decimal, b: Decimal) -> Result<Decimal, &'static str> {
        exact_binary(ArithmeticOp::parse(op), a, b).map_err(Into::into)
    }

    /// VAL-EXACT-1: compare after checked exact scale alignment.
    pub fn exact_compare(a: Decimal, b: Decimal) -> Result<std::cmp::Ordering, &'static str> {
        exact_compare(a, b).map_err(Into::into)
    }

    pub fn coefficient(self, value: Decimal) -> Result<i128, &'static str> {
        coefficient(self.scale, value).map_err(Into::into)
    }

    /// FOLD-RESCALE / VAL-ROUND: quantize at an explicit result-scale site.
    /// Higher source precision is accepted here; inexact results obey the mode.
    /// Invalid target scales and intermediate or exact-decimal overflow refuse.
    pub fn rescale(self, value: Decimal) -> Result<Decimal, &'static str> {
        rescale(self, value).map_err(Into::into)
    }

    /// VAL-ROUND: divide exact operands directly into a declared rounding site.
    pub fn divide(self, a: Decimal, b: Decimal) -> Result<Decimal, &'static str> {
        divide(self, a, b).map_err(Into::into)
    }

    pub fn binary(self, op: &str, a: Decimal, b: Decimal) -> Result<Decimal, &'static str> {
        binary(self, ArithmeticOp::parse(op), a, b).map_err(Into::into)
    }

    /// FOLD-ARITHMETIC: the declared rounding of an exact signed quotient.
    fn quotient(self, numerator: i128, denominator: i128) -> Result<i128, QuotientRefusal> {
        rounded_quotient(self.rounding, numerator, denominator)
    }
}

/// VAL-ROUND: explicit modes override inherited sites; absent modes never round.
fn rounding_site(
    scale: u32,
    mode: Option<Rounding>,
    inherited: Option<ScaledArithmetic>,
    exact: bool,
) -> Result<Option<ScaledArithmetic>, ScaledRefusal> {
    let rounding = match (mode, inherited) {
        (Some(mode), _) => mode,
        (None, Some(site)) => site.rounding,
        (None, None) if exact => return Err(ScaledRefusal::RoundingUndeclared),
        (None, None) => return Ok(None),
    };
    if scale > 18 {
        return Err(ScaledRefusal::InvalidSiteScale);
    }
    Ok(Some(ScaledArithmetic { scale, rounding }))
}

/// VAL-EXACT-1: exact operations derive their scale without a rounding site.
fn exact_result_scale(op: ArithmeticOp, a: u32, b: u32) -> Result<u32, ScaledRefusal> {
    let scale = match op {
        ArithmeticOp::Add | ArithmeticOp::Subtract => {
            if a >= b {
                a
            } else {
                b
            }
        }
        ArithmeticOp::Multiply => a.checked_add(b).ok_or(ScaledRefusal::ExactScaleOverflow)?,
        ArithmeticOp::Divide | ArithmeticOp::Other => return Err(ScaledRefusal::NeedsRoundingSite),
    };
    if scale <= 18 {
        Ok(scale)
    } else {
        Err(ScaledRefusal::ExactScaleExceeded)
    }
}

/// An exact coefficient at a scale as a decimal, or a range refusal.
fn to_decimal(coefficient: i128, scale: u32) -> Result<Decimal, ScaledRefusal> {
    Decimal::try_from_i128_with_scale(coefficient, scale)
        .ok()
        .ok_or(ScaledRefusal::DecimalRange)
}

/// VAL-EXACT-1: checked addition, subtraction and multiplication never round.
fn exact_binary(op: ArithmeticOp, a: Decimal, b: Decimal) -> Result<Decimal, ScaledRefusal> {
    let scale = exact_result_scale(op, a.scale(), b.scale())?;
    let coefficient = match op {
        ArithmeticOp::Multiply => a.mantissa().checked_mul(b.mantissa()),
        ArithmeticOp::Add => coefficient(scale, a)?.checked_add(coefficient(scale, b)?),
        ArithmeticOp::Subtract => coefficient(scale, a)?.checked_sub(coefficient(scale, b)?),
        ArithmeticOp::Divide | ArithmeticOp::Other => {
            return Err(ScaledRefusal::UnsupportedExactOperation);
        }
    }
    .ok_or(ScaledRefusal::ExactCoefficientOverflow)?;
    to_decimal(coefficient, scale)
}

/// VAL-EXACT-1: compare after checked exact scale alignment.
fn exact_compare(a: Decimal, b: Decimal) -> Result<std::cmp::Ordering, ScaledRefusal> {
    let scale = exact_result_scale(ArithmeticOp::Add, a.scale(), b.scale())?;
    Ok(coefficient(scale, a)?.cmp(&coefficient(scale, b)?))
}

/// FOLD-SCALED: a value's exact integer coefficient at a declared scale.
fn coefficient(scale: u32, value: Decimal) -> Result<i128, ScaledRefusal> {
    let value = value.normalize();
    if scale > 18 {
        return Err(ScaledRefusal::OutsideDeclaredScale);
    }
    let places = scale
        .checked_sub(value.scale())
        .ok_or(ScaledRefusal::OutsideDeclaredScale)?;
    value
        .mantissa()
        .checked_mul(10_i128.pow(places))
        .ok_or(ScaledRefusal::ScaledCoefficientOverflow)
}

/// FOLD-RESCALE / VAL-ROUND: quantize at an explicit result-scale site.
fn rescale(profile: ScaledArithmetic, value: Decimal) -> Result<Decimal, ScaledRefusal> {
    if profile.scale > 18 {
        return Err(ScaledRefusal::OutsideDeclaredScale);
    }
    let value = value.normalize();
    let coefficient = if profile.scale >= value.scale() {
        value
            .mantissa()
            .checked_mul(10_i128.pow(profile.scale - value.scale()))
            .ok_or(ScaledRefusal::ScaledCoefficientOverflow)?
    } else {
        profile.quotient(value.mantissa(), 10_i128.pow(value.scale() - profile.scale))?
    };
    to_decimal(coefficient, profile.scale)
}

/// VAL-ROUND: divide exact operands directly into a declared rounding site.
fn divide(profile: ScaledArithmetic, a: Decimal, b: Decimal) -> Result<Decimal, ScaledRefusal> {
    exact_result_scale(ArithmeticOp::Add, a.scale(), b.scale())?;
    if profile.scale > 18 {
        return Err(ScaledRefusal::OutsideDeclaredScale);
    }
    let exponent = i64::from(profile.scale) + i64::from(b.scale()) - i64::from(a.scale());
    let places = u32::try_from(exponent.unsigned_abs())
        .ok()
        .ok_or(ScaledRefusal::DivisionScaleOverflow)?;
    let factor = 10_i128.pow(places);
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
    to_decimal(profile.quotient(numerator, denominator)?, profile.scale)
}

/// FOLD-SCALED: one scaled operation on exact operands at the declared scale.
fn binary(
    profile: ScaledArithmetic,
    op: ArithmeticOp,
    a: Decimal,
    b: Decimal,
) -> Result<Decimal, ScaledRefusal> {
    let (a, b) = (
        coefficient(profile.scale, a)?,
        coefficient(profile.scale, b)?,
    );
    let factor = 10_i128.pow(profile.scale);
    let checked = match op {
        ArithmeticOp::Add => a.checked_add(b),
        ArithmeticOp::Subtract => a.checked_sub(b),
        ArithmeticOp::Multiply => Some(profile.quotient(
            a.checked_mul(b).ok_or(ScaledRefusal::ProductOverflow)?,
            factor,
        )?),
        ArithmeticOp::Divide => Some(
            profile.quotient(
                a.checked_mul(factor)
                    .ok_or(ScaledRefusal::DividendOverflow)?,
                b,
            )?,
        ),
        ArithmeticOp::Other => return Err(ScaledRefusal::UnsupportedScaledOperation),
    }
    .ok_or(ScaledRefusal::ScaledCoefficientOverflow)?;
    to_decimal(checked, profile.scale)
}

/// FOLD-ARITHMETIC: exact signed remainders select the declared rounding rule.
fn rounded_quotient(
    rounding: Rounding,
    numerator: i128,
    denominator: i128,
) -> Result<i128, QuotientRefusal> {
    let quotient = numerator
        .checked_div(denominator)
        .ok_or(QuotientRefusal::DivisorOrOverflow)?;
    let remainder = numerator
        .checked_rem(denominator)
        .ok_or(QuotientRefusal::RemainderOverflow)?;
    if remainder == 0 {
        return Ok(quotient);
    }
    let round = match rounding {
        Rounding::Refuse => return Err(QuotientRefusal::Inexact),
        Rounding::TowardZero => false,
        Rounding::Floor => (numerator < 0) != (denominator < 0),
        Rounding::HalfEven | Rounding::HalfAwayFromZero => {
            let magnitude = remainder.unsigned_abs();
            let complement = denominator.unsigned_abs() - magnitude;
            magnitude > complement
                || (magnitude == complement
                    && (rounding == Rounding::HalfAwayFromZero || quotient % 2 != 0))
        }
    };
    if round {
        let direction = if (numerator < 0) == (denominator < 0) {
            1
        } else {
            -1
        };
        quotient
            .checked_add(direction)
            .ok_or(QuotientRefusal::RoundingOverflow)
    } else {
        Ok(quotient)
    }
}

#[cfg(kani)]
#[path = "../../../../../verification/ordered-fold-v1/scaled_kani.rs"]
mod proof;

#[cfg(test)]
mod tests {
    use super::*;
    fn calculate(op: &str, a: &str, b: &str, rounding: Rounding) -> Result<String, &'static str> {
        ScaledArithmetic { scale: 2, rounding }
            .binary(op, a.parse().unwrap(), b.parse().unwrap())
            .map(|n| n.normalize().to_string())
    }
    #[test]
    fn explicit_rescale_covers_signed_midpoints_and_refusal_boundaries() {
        for (mode, expected) in [
            (Rounding::TowardZero, "1.00"),
            (Rounding::HalfEven, "1.00"),
            (Rounding::HalfAwayFromZero, "1.01"),
        ] {
            let p = ScaledArithmetic {
                scale: 2,
                rounding: mode,
            };
            for sign in ["", "-"] {
                let n = p.rescale(format!("{sign}1.005").parse().unwrap()).unwrap();
                assert_eq!(n.to_string(), format!("{sign}{expected}"));
            }
        }
        let p = ScaledArithmetic {
            scale: 2,
            rounding: Rounding::Refuse,
        };
        assert_eq!(
            p.rescale("1.0100".parse().unwrap()).unwrap().to_string(),
            "1.01"
        );
        assert!(p.rescale("1.005".parse().unwrap()).is_err());
        assert!(p.rescale(Decimal::MAX).is_err());
        assert!(
            ScaledArithmetic { scale: 18, ..p }
                .rescale(Decimal::MAX)
                .is_err()
        );
        assert!(
            ScaledArithmetic { scale: 19, ..p }
                .rescale(Decimal::ZERO)
                .is_err()
        );
        assert_eq!(
            ScaledArithmetic { scale: 18, ..p }
                .rescale(Decimal::ZERO)
                .unwrap()
                .scale(),
            18
        );
        assert_eq!(
            p.rescale("0.0000000000000000000000000001".parse().unwrap()),
            Err("inexact result refused")
        );
    }

    #[test]
    fn store_rounding_does_not_quantize_exact_intermediate_products() {
        let p = ScaledArithmetic {
            scale: 3,
            rounding: Rounding::Refuse,
        };
        let intermediate = p
            .binary("Multiply", "1.25".parse().unwrap(), "0.1".parse().unwrap())
            .unwrap();
        let exact = p
            .binary("Multiply", intermediate, Decimal::from(100))
            .unwrap();
        let site = ScaledArithmetic {
            scale: 2,
            rounding: Rounding::HalfEven,
        };
        assert_eq!(site.rescale(exact).unwrap().to_string(), "12.50");
        assert!(
            ScaledArithmetic {
                rounding: Rounding::Refuse,
                ..site
            }
            .binary("Multiply", "1.25".parse().unwrap(), "0.1".parse().unwrap())
            .is_err()
        );
    }

    #[test]
    fn declared_rounding_is_symmetric_and_uses_exact_remainders() {
        for (rounding, eighth, three_eighths) in [
            (Rounding::TowardZero, "0.12", "0.37"),
            (Rounding::HalfEven, "0.12", "0.38"),
            (Rounding::HalfAwayFromZero, "0.13", "0.38"),
        ] {
            for (a, result) in [("1", eighth), ("3", three_eighths)] {
                assert_eq!(calculate("Divide", a, "8", rounding), Ok(result.into()));
                assert_eq!(
                    calculate("Divide", &format!("-{a}"), "8", rounding),
                    Ok(format!("-{result}"))
                );
                assert_eq!(
                    calculate("Divide", a, "-8", rounding),
                    Ok(format!("-{result}"))
                );
            }
        }
        assert_eq!(
            calculate("Divide", "1", "4", Rounding::Refuse),
            Ok("0.25".into())
        );
        assert!(calculate("Divide", "1", "8", Rounding::Refuse).is_err());
    }
    #[test]
    fn vm_policy_shares_fuel_and_refuses_implicit_numeric_fallbacks() {
        use crate::{Variable, compile_expression, meter::Meter, vm::VM};
        let meter = Meter::new(1000);
        let mut vm = VM::new();
        vm.set_meter(Some(meter.with_arithmetic(ScaledArithmetic {
            scale: 2,
            rounding: Rounding::HalfAwayFromZero,
        })));
        let value = compile_expression("1 / 8")
            .unwrap()
            .evaluate_with(Variable::Null, &mut vm)
            .unwrap();
        assert_eq!(value, Variable::Number("0.13".parse().unwrap()));
        assert!(meter.used() > 0);
        for source in ["1 / 0", "sum([1, 2])", "round(1.25)", "2 ^ 3", "0.001 + 1"] {
            assert!(
                compile_expression(source)
                    .unwrap()
                    .evaluate_with(Variable::Null, &mut vm)
                    .is_err(),
                "{source}"
            );
        }
    }

    #[test]
    fn profiled_identity_negation_and_nested_outputs_require_exact_inputs() {
        use crate::{Variable, compile_expression, meter::Meter, vm::VM};
        let mut vm = VM::new();
        vm.set_meter(Some(Meter::new(1000).with_arithmetic(ScaledArithmetic {
            scale: 2,
            rounding: Rounding::Refuse,
        })));
        for source in ["x", "-x", "{nested:[x]}"] {
            let context = |n: &str| {
                Variable::from_object(
                    [(Variable::key("x"), Variable::Number(n.parse().unwrap()))]
                        .into_iter()
                        .collect(),
                )
            };
            let expression = compile_expression(source).unwrap();
            assert!(expression.evaluate_with(context("0.001"), &mut vm).is_err());
            assert!(expression.evaluate_with(context("0.01"), &mut vm).is_ok());
        }
    }

    #[test]
    fn exact_operations_and_refusal_boundaries() {
        for (op, a, b, result) in [
            ("Add", "0.1", "0.2", "0.3"),
            ("Subtract", "0.1", "0.2", "-0.1"),
            ("Multiply", "1.25", "2", "2.5"),
            ("Multiply", "0.5", "0.25", "0.12"),
        ] {
            assert_eq!(calculate(op, a, b, Rounding::HalfEven), Ok(result.into()));
        }
        for (op, a, b) in [
            ("Divide", "0", "0"),
            ("Add", "0.001", "1"),
            ("Multiply", "79228162514264337593543950335", "100"),
            ("Add", "79228162514264337593543950335", "1"),
        ] {
            assert!(calculate(op, a, b, Rounding::Refuse).is_err());
        }
        let profile = ScaledArithmetic {
            scale: 18,
            rounding: Rounding::Refuse,
        };
        assert!(
            profile
                .binary(
                    "Add",
                    Decimal::ZERO,
                    "0.000000000000000001".parse().unwrap()
                )
                .is_ok()
        );
        assert!(
            ScaledArithmetic {
                scale: 19,
                ..profile
            }
            .coefficient(Decimal::ZERO)
            .is_err()
        );
    }
    #[test]
    fn derived_exact_operations_preserve_intermediates_and_refuse_overflow() {
        let product = ScaledArithmetic::exact_binary(
            "Multiply",
            "1.25".parse().unwrap(),
            "0.1".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(product.to_string(), "0.125");
        let result =
            ScaledArithmetic::exact_binary("Multiply", product, Decimal::from(100)).unwrap();
        assert_eq!(
            ScaledArithmetic {
                scale: 2,
                rounding: Rounding::HalfEven
            }
            .rescale(result)
            .unwrap()
            .to_string(),
            "12.50"
        );
        for (op, a, b) in [
            ("Add", Decimal::MAX, Decimal::ONE),
            ("Subtract", Decimal::MIN, Decimal::ONE),
            ("Multiply", Decimal::MAX, Decimal::MAX),
        ] {
            assert!(ScaledArithmetic::exact_binary(op, a, b).is_err());
        }
        assert!(ScaledArithmetic::exact_binary("Divide", Decimal::ONE, Decimal::ONE).is_err());
    }
}
