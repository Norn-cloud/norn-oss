use norn_core::Dec;
use norn_core::scaled_quotient::{Rounding, rounded_quotient};
use norn_ir::v2::goal::{GoalDirection, GoalObjective};
use serde_json::Value;

pub const SCORE_SCALE: u8 = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeightedScore {
    pub contributions: Vec<String>,
    pub score: String,
}

#[derive(Clone, Copy)]
struct Ratio {
    numerator: i128,
    denominator: i128,
}

impl Ratio {
    const ZERO: Self = Self {
        numerator: 0,
        denominator: 1,
    };

    fn reduced(numerator: i128, denominator: i128) -> Option<Self> {
        let (mut left, mut right) = (numerator.checked_abs()?, denominator);
        while right != 0 {
            (left, right) = (right, left.checked_rem(right)?);
        }
        Some(Self {
            numerator: numerator.checked_div(left)?,
            denominator: denominator.checked_div(left)?,
        })
    }

    fn times(self, other: Self) -> Option<Self> {
        let left = Self::reduced(self.numerator, other.denominator)?;
        let right = Self::reduced(other.numerator, self.denominator)?;
        Some(Self {
            numerator: left.numerator.checked_mul(right.numerator)?,
            denominator: left.denominator.checked_mul(right.denominator)?,
        })
    }

    fn plus(self, other: Self) -> Option<Self> {
        let shared = Self::reduced(self.denominator, other.denominator)?;
        let denominator = self.denominator.checked_mul(shared.denominator)?;
        let left = self.numerator.checked_mul(shared.denominator)?;
        let right = other.numerator.checked_mul(shared.numerator)?;
        Self::reduced(left.checked_add(right)?, denominator)
    }

    fn render(self) -> Option<String> {
        let scaled = Self {
            numerator: 10_i128.checked_pow(u32::from(SCORE_SCALE))?,
            denominator: 1,
        };
        let shifted = self.times(scaled)?;
        rounded_quotient(Rounding::HalfEven, shifted.numerator, shifted.denominator)
            .ok()
            .and_then(|mantissa| Dec::new(mantissa, SCORE_SCALE))
            .map(|value| value.to_string())
    }
}

fn exact(text: &str) -> Option<Ratio> {
    let value = Dec::parse(text)?;
    let denominator = 10_i128.checked_pow(u32::from(value.scale()))?;
    Ratio::reduced(value.mantissa(), denominator)
}

fn measured(value: &Value) -> Option<Ratio> {
    match value {
        Value::Number(number) => exact(&number.to_string()),
        Value::String(text) => exact(text),
        Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    }
}

fn contribution(objective: &GoalObjective, weight: u16, value: &Value) -> Option<Ratio> {
    let per = exact(objective.per.as_str()).filter(|per| per.numerator > 0)?;
    let weight = i128::from(weight);
    let signed = match objective.direction {
        GoalDirection::Min => weight.checked_neg()?,
        GoalDirection::Max => weight,
    };
    let scale = Ratio::reduced(per.denominator, per.numerator)?;
    let weight = Ratio {
        numerator: signed,
        denominator: 1,
    };
    measured(value)?.times(scale)?.times(weight)
}

#[must_use]
pub fn weighted_score(terms: &[(&GoalObjective, u16, &Value)]) -> Option<WeightedScore> {
    let mut total = Ratio::ZERO;
    let mut contributions = Vec::with_capacity(terms.len());
    for (objective, weight, value) in terms {
        let term = contribution(objective, *weight, value)?;
        contributions.push(term.render()?);
        total = total.plus(term)?;
    }
    Some(WeightedScore {
        contributions,
        score: total.render()?,
    })
}
