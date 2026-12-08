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

#[cfg(test)]
mod tests {
    use super::*;
    const ALL_ROUNDINGS: [Rounding; 5] = [
        Rounding::Refuse,
        Rounding::TowardZero,
        Rounding::HalfEven,
        Rounding::HalfAwayFromZero,
        Rounding::Floor,
    ];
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

    #[test]
    fn rounding_obeys_nearest_and_tie_laws_exhaustively() {
        for rounding in ALL_ROUNDINGS {
            let profile = ScaledArithmetic { scale: 0, rounding };
            for n in i8::MIN..=i8::MAX {
                let n = i128::from(n);
                for d in i8::MIN..=i8::MAX {
                    let d = i128::from(d);
                    let result = profile.quotient(n, d);
                    if d == 0 || (rounding == Rounding::Refuse && n % d != 0) {
                        assert!(result.is_err());
                        continue;
                    }
                    let actual = result.unwrap();
                    match rounding {
                        Rounding::Refuse | Rounding::TowardZero => assert_eq!(actual, n / d),
                        Rounding::Floor => {
                            let (n, d) = if d < 0 { (-n, -d) } else { (n, d) };
                            assert!(actual * d <= n && n < (actual + 1) * d);
                        }
                        Rounding::HalfEven | Rounding::HalfAwayFromZero => {
                            let error = (n - actual * d).abs();
                            assert!(2 * error <= d.abs());
                            if 2 * error == d.abs() {
                                if rounding == Rounding::HalfEven {
                                    assert_eq!(actual % 2, 0);
                                } else {
                                    assert_eq!(actual.abs(), (n / d).abs() + 1);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn full_width_quotient_and_scale_validation_boundaries() {
        let wide_ns = [
            i128::MIN,
            i128::MIN + 1,
            i128::MIN / 2,
            -2,
            -1,
            0,
            1,
            2,
            i128::MAX / 2,
            i128::MAX - 1,
            i128::MAX,
        ];
        for rounding in ALL_ROUNDINGS {
            let profile = ScaledArithmetic { scale: 0, rounding };
            for n in wide_ns {
                for d in [0_i128, 1, -1] {
                    let result = profile.quotient(n, d);
                    if d == 0 || (n == i128::MIN && d == -1) {
                        assert!(result.is_err());
                    } else {
                        assert_eq!(result.unwrap(), if d == 1 { n } else { -n });
                    }
                }
            }
        }
        let scales: Vec<u32> = (0..=20).chain([28, 38, 39, u32::MAX]).collect();
        for &scale in &scales {
            for rounding in ALL_ROUNDINGS {
                let profile = ScaledArithmetic { scale, rounding };
                for n in i8::MIN..=i8::MAX {
                    let n = i128::from(n);
                    let result = profile.coefficient(Decimal::from_i128_with_scale(n, 0));
                    if scale > 18 {
                        assert!(result.is_err());
                    } else {
                        assert_eq!(result.unwrap(), n * 10_i128.pow(scale));
                    }
                }
            }
        }
    }

    #[test]
    fn bounded_binary_ops_and_overflow_refusals() {
        let profile = ScaledArithmetic {
            scale: 0,
            rounding: Rounding::Refuse,
        };
        for a in i8::MIN..=i8::MAX {
            let a = i128::from(a);
            let da = Decimal::from_i128_with_scale(a, 0);
            for b in i8::MIN..=i8::MAX {
                let b = i128::from(b);
                let db = Decimal::from_i128_with_scale(b, 0);
                for (op, name) in [
                    (0_u8, "Add"),
                    (1, "Subtract"),
                    (2, "Multiply"),
                    (3, "Divide"),
                ] {
                    let result = profile.binary(name, da, db);
                    if op == 3 && (b == 0 || a % b != 0) {
                        assert!(result.is_err());
                    } else {
                        let expected = match op {
                            0 => a + b,
                            1 => a - b,
                            2 => a * b,
                            _ => a / b,
                        };
                        assert_eq!(profile.coefficient(result.unwrap()).unwrap(), expected);
                    }
                }
            }
        }
        let huge = Decimal::from_i128_with_scale(100_000_000_000_000_000_000, 0);
        for rounding in ALL_ROUNDINGS {
            for (scale, op, a, b) in [
                (0_u32, "Multiply", huge, huge),
                (18, "Divide", huge, Decimal::ONE),
                (0, "Add", Decimal::MAX, Decimal::ONE),
                (0, "Subtract", Decimal::MIN, Decimal::ONE),
            ] {
                assert!(
                    ScaledArithmetic { scale, rounding }
                        .binary(op, a, b)
                        .is_err()
                );
            }
        }
    }

    #[test]
    fn explicit_rescale_exhaustive_and_invalid_boundaries() {
        for rounding in ALL_ROUNDINGS {
            for target in 0_u32..5 {
                let profile = ScaledArithmetic {
                    scale: target,
                    rounding,
                };
                let scale_factor = 10_i128.pow(target);
                for source in 0_u32..5 {
                    let denominator = 10_i128.pow(source);
                    for n in i8::MIN..=i8::MAX {
                        let n = i128::from(n);
                        let result = profile.rescale(Decimal::from_i128_with_scale(n, source));
                        let numerator = n * scale_factor;
                        let q = numerator / denominator;
                        let remainder = numerator % denominator;
                        if rounding == Rounding::Refuse && remainder != 0 {
                            assert!(result.is_err());
                            continue;
                        }
                        let actual = profile.coefficient(result.unwrap()).unwrap();
                        match rounding {
                            Rounding::Refuse | Rounding::TowardZero => assert_eq!(actual, q),
                            Rounding::Floor => assert!(
                                actual * denominator <= numerator
                                    && numerator < (actual + 1) * denominator
                            ),
                            Rounding::HalfEven | Rounding::HalfAwayFromZero => {
                                let error = (numerator - actual * denominator).abs();
                                assert!(2 * error <= denominator);
                                if 2 * error == denominator {
                                    if rounding == Rounding::HalfEven {
                                        assert_eq!(actual % 2, 0);
                                    } else {
                                        assert_eq!(actual.abs(), q.abs() + 1);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            for target in [19_u32, 20, 28, 39, u32::MAX] {
                assert!(
                    ScaledArithmetic {
                        scale: target,
                        rounding
                    }
                    .rescale(Decimal::ZERO)
                    .is_err()
                );
            }
            let max_scale = ScaledArithmetic {
                scale: 18,
                rounding,
            };
            assert!(max_scale.rescale(Decimal::MAX).is_err());
            assert!(max_scale.rescale(Decimal::MIN).is_err());
        }
    }

    #[test]
    fn derived_scales_exact_division_and_rounding_site_laws() {
        let scales: Vec<u32> = (0..=20).chain([28, u32::MAX - 1, u32::MAX]).collect();
        for &a in &scales {
            for &b in &scales {
                for multiply in [false, true] {
                    let op = if multiply { "Multiply" } else { "Add" };
                    let expected = if multiply {
                        u64::from(a) + u64::from(b)
                    } else {
                        u64::from(a.max(b))
                    };
                    assert_eq!(
                        ScaledArithmetic::exact_result_scale(op, a, b)
                            .ok()
                            .map(u64::from),
                        (expected <= 18).then_some(expected)
                    );
                }
                assert_eq!(
                    ScaledArithmetic::exact_result_scale("Add", a, b),
                    ScaledArithmetic::exact_result_scale("Subtract", a, b)
                );
            }
        }
        let site = ScaledArithmetic {
            scale: 0,
            rounding: Rounding::TowardZero,
        };
        for a in i8::MIN..=i8::MAX {
            let a = i16::from(a);
            let result = site.divide(Decimal::from(a), Decimal::from(2)).unwrap();
            assert_eq!(result.mantissa(), i128::from(a / 2));
            assert_eq!(result.scale(), 0);
        }
        assert!(site.divide(Decimal::ONE, Decimal::ZERO).is_err());
        assert!(
            ScaledArithmetic { scale: 19, ..site }
                .divide(Decimal::ZERO, Decimal::ONE)
                .is_err()
        );

        let modes = [
            None,
            Some(Rounding::Refuse),
            Some(Rounding::TowardZero),
            Some(Rounding::HalfEven),
            Some(Rounding::HalfAwayFromZero),
            Some(Rounding::Floor),
        ];
        for scale in [0_u32, 1, 2, 17, 18, 19, 28, u32::MAX] {
            for declared in modes {
                for inherited_mode in modes {
                    let inherited =
                        inherited_mode.map(|rounding| ScaledArithmetic { scale: 2, rounding });
                    for exact in [false, true] {
                        let result =
                            ScaledArithmetic::rounding_site(scale, declared, inherited, exact);
                        if let Some(resolved) = result.as_ref().ok().and_then(|s| *s) {
                            assert!(scale <= 18);
                            assert_eq!(resolved.scale, scale);
                            assert_eq!(
                                Some(resolved.rounding),
                                declared.or_else(|| inherited.map(|s| s.rounding))
                            );
                        }
                        assert_eq!(
                            matches!(result, Ok(None)),
                            declared.is_none() && inherited.is_none() && !exact
                        );
                        assert_eq!(
                            result.is_err(),
                            (declared.is_none() && inherited.is_none() && exact)
                                || (scale > 18
                                    && (declared.is_some() || inherited.is_some() || exact))
                        );
                    }
                }
            }
        }
    }
}
