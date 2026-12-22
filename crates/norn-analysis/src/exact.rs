use norn_ir::entity_v2::property::DecimalLiteral;
use norn_ir::v2::analysis::AnalysisBlocker;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Exact {
    pub(crate) mantissa: i128,
    pub(crate) scale: u8,
}

const MAX_SCALE: u8 = 28;

pub(crate) fn power(scale: u8) -> Option<i128> {
    10_i128.checked_pow(u32::from(scale))
}

impl Exact {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (negative, digits) = text
            .strip_prefix('-')
            .map_or((false, text), |rest| (true, rest));
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        let dotted = digits.contains('.');
        let scale = u8::try_from(fraction.len()).ok()?;
        if whole.is_empty()
            || (dotted && fraction.is_empty())
            || scale > MAX_SCALE
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let mut mantissa = 0_i128;
        for byte in whole.bytes().chain(fraction.bytes()) {
            mantissa = mantissa
                .checked_mul(10)?
                .checked_add(i128::from(byte.checked_sub(b'0')?))?;
        }
        if negative {
            mantissa = mantissa.checked_neg()?;
        }
        Some(Self { mantissa, scale })
    }

    pub(crate) fn cell(value: &Value) -> Option<Self> {
        match value {
            Value::String(text) => Self::parse(text),
            Value::Number(number) => number.as_i64().map(|n| Self {
                mantissa: i128::from(n),
                scale: 0,
            }),
            Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
        }
    }

    pub(crate) fn at(self, scale: u8) -> Option<i128> {
        self.mantissa
            .checked_mul(power(scale.checked_sub(self.scale)?)?)
    }
}

pub(crate) fn literal(mantissa: i128, scale: u8) -> Result<DecimalLiteral, AnalysisBlocker> {
    let render = || {
        let digits = mantissa.unsigned_abs().to_string();
        let places = usize::from(scale);
        let width = places.checked_add(1)?;
        let padded = format!("{digits:0>width$}");
        let (whole, fraction) = padded.split_at_checked(padded.len().checked_sub(places)?)?;
        let sign = if mantissa < 0 { "-" } else { "" };
        Some(if fraction.is_empty() {
            format!("{sign}{whole}")
        } else {
            format!("{sign}{whole}.{fraction}")
        })
    };
    render()
        .map(DecimalLiteral)
        .ok_or(AnalysisBlocker::TooLarge)
}

pub(crate) fn divide_nearest(numerator: i128, denominator: i128) -> Option<i128> {
    if denominator <= 0 {
        return None;
    }
    let quotient = numerator.checked_div_euclid(denominator)?;
    let rest = numerator.checked_rem_euclid(denominator)?;
    if rest.checked_mul(2)? >= denominator {
        quotient.checked_add(1)
    } else {
        Some(quotient)
    }
}

pub(crate) fn median(sorted: &[i128]) -> Option<i128> {
    let upper = *sorted.get(sorted.len().checked_div(2)?)?;
    let lower = *sorted.get(sorted.len().checked_sub(1)?.checked_div(2)?)?;
    divide_nearest(lower.checked_add(upper)?, 2)
}
