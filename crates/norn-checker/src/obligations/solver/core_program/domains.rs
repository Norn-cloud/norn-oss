use norn_core::{Dec, Value};
use norn_ir::calendar::{civil_from_days, days_from_civil};
use norn_ir::v2::core::{CoreProgram, Literal, Op};
use norn_ir::v2::ty::{CoreType, DecimalTy};

use crate::core_expr::each_op;

const MAX_LABELS: usize = 512;
const LAST_YEAR: u16 = 9999;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParamKind {
    Bool,
    Int,
    Decimal,
    Label,
    Date,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ParamDomain {
    pub(super) kind: ParamKind,
    pub(super) scale: u8,
    pub(super) lo: i128,
    pub(super) hi: i128,
}

#[derive(Default)]
pub(super) struct Labels(Vec<String>);

impl Labels {
    pub(super) fn of(program: &CoreProgram) -> Result<Self, String> {
        let mut labels = Self::default();
        for param in program.params.iter() {
            if let CoreType::Enum { values } = &param.ty {
                for value in values {
                    labels.intern(value)?;
                }
            }
        }
        let mut constants = Vec::new();
        each_op(program, &mut |op| {
            if let Op::Const {
                value: Literal::Enum(label),
            } = op
            {
                constants.push(label.as_str());
            }
        });
        for label in constants {
            labels.intern(label)?;
        }
        Ok(labels)
    }

    fn intern(&mut self, label: &str) -> Result<(), String> {
        if self.0.iter().any(|known| known == label) {
            return Ok(());
        }
        if self.0.len() >= MAX_LABELS {
            return Err("enum label budget exceeded".to_owned());
        }
        self.0.push(label.to_owned());
        Ok(())
    }

    pub(super) fn code(&self, label: &str) -> Option<i128> {
        let index = self.0.iter().position(|known| known == label)?;
        i128::try_from(index).ok()
    }

    fn label(&self, code: i128) -> Option<&String> {
        self.0.get(usize::try_from(code).ok()?)
    }
}

pub(super) fn decimal_mantissa(text: &str, scale: u8) -> Option<i128> {
    let dec = Dec::parse(text)?;
    let shift = scale.checked_sub(dec.scale())?;
    let factor = 10_i128.checked_pow(u32::from(shift))?;
    dec.mantissa().checked_mul(factor)
}

pub(super) fn date_number(text: &str) -> Option<i128> {
    let date = norn_core::Date::parse(text)?;
    days_from_civil(
        i64::from(date.year()),
        u32::from(date.month()),
        u32::from(date.day()),
    )
    .map(i128::from)
}

fn date_value(days: i128) -> Option<Value> {
    let (year, month, day) = civil_from_days(i64::try_from(days).ok()?)?;
    norn_core::Date::new(
        u16::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    )
    .map(Value::Date)
}

pub(super) const fn decimal(ty: &CoreType) -> Option<&DecimalTy> {
    if let CoreType::Decimal(amount) = ty {
        Some(amount)
    } else if let CoreType::Quantity(quantity) = ty {
        Some(&quantity.amount)
    } else {
        None
    }
}

pub(super) fn param_domain(ty: &CoreType, labels: &Labels) -> Option<ParamDomain> {
    let unscaled = |kind, lo, hi| ParamDomain {
        kind,
        scale: 0,
        lo,
        hi,
    };
    if let Some(amount) = decimal(ty) {
        if amount.scale > 18 || amount.rounding.is_some() {
            return None;
        }
        let lo = decimal_mantissa(&amount.lo.0, amount.scale)?;
        let hi = decimal_mantissa(&amount.hi.0, amount.scale)?;
        return (lo <= hi).then_some(ParamDomain {
            kind: ParamKind::Decimal,
            scale: amount.scale,
            lo,
            hi,
        });
    }
    if let CoreType::Int(range) = ty {
        return Some(unscaled(
            ParamKind::Int,
            i128::from(range.lo),
            i128::from(range.hi),
        ));
    }
    if let CoreType::Enum { values } = ty {
        let codes = values
            .iter()
            .map(|value| labels.code(value))
            .collect::<Option<Vec<_>>>()?;
        let (lo, hi) = (codes.iter().min()?, codes.iter().max()?);
        return Some(unscaled(ParamKind::Label, *lo, *hi));
    }
    if matches!(ty, CoreType::Date) {
        let last = days_from_civil(i64::from(LAST_YEAR), 12, 31)?;
        return Some(unscaled(
            ParamKind::Date,
            date_number("0001-01-01")?,
            i128::from(last),
        ));
    }
    matches!(ty, CoreType::Bool).then(|| unscaled(ParamKind::Bool, 0, 1))
}

pub(crate) fn sample(ty: &CoreType) -> Option<Value> {
    if let CoreType::Enum { values } = ty {
        return values.first().cloned().map(Value::Text);
    }
    if matches!(ty, CoreType::Text { .. }) {
        return Some(Value::Text(String::new()));
    }
    if matches!(ty, CoreType::Option { .. }) {
        return Some(Value::None);
    }
    let labels = Labels::default();
    let domain = param_domain(ty, &labels)?;
    model_values(&[domain.lo], &[domain], &labels)?.pop()
}

pub(super) fn exact(ty: &CoreType, scale: u8) -> bool {
    decimal(ty).map_or_else(
        || {
            matches!(
                ty,
                CoreType::Bool | CoreType::Int(_) | CoreType::Enum { .. } | CoreType::Date
            )
        },
        |amount| amount.scale <= scale && amount.rounding.is_none(),
    )
}

pub(super) fn model_values(
    raw: &[i128],
    domains: &[ParamDomain],
    labels: &Labels,
) -> Option<Vec<Value>> {
    raw.iter()
        .zip(domains)
        .map(|(&value, domain)| match domain.kind {
            ParamKind::Bool => Some(Value::Bool(value != 0)),
            ParamKind::Int => i64::try_from(value).ok().map(Value::Int),
            ParamKind::Decimal => Dec::new(value, domain.scale).map(Value::Dec),
            ParamKind::Label => labels.label(value).cloned().map(Value::Text),
            ParamKind::Date => date_value(value),
        })
        .collect()
}
