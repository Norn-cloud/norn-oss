use std::cmp::Ordering;

use super::bounds::{MAX_LIST_ITEMS, type_weight};
use super::{Registers, charge_units};
use crate::decimal::Dec;
use crate::ir::{RowComparison, TallyFilter, TallyMeasure};
use crate::value::{Ty, Value};
use crate::{Fault, Result};

pub(super) struct Plan {
    cost: u64,
    scale: u8,
}

fn holds(cmp: RowComparison, order: Ordering) -> bool {
    match cmp {
        RowComparison::Equal => order.is_eq(),
        RowComparison::NotEqual => order.is_ne(),
        RowComparison::Less => order.is_lt(),
        RowComparison::LessOrEqual => order.is_le(),
        RowComparison::Greater => order.is_gt(),
        RowComparison::GreaterOrEqual => order.is_ge(),
    }
}

fn comparable(cmp: RowComparison, lhs: &Ty, rhs: &Ty) -> Result<()> {
    let equality = matches!(cmp, RowComparison::Equal | RowComparison::NotEqual);
    let ok = match (lhs, rhs) {
        (l, r) if l.is_numeric() && r.is_numeric() => l.unit() == r.unit(),
        (Ty::Date, Ty::Date) | (Ty::Instant, Ty::Instant) | (Ty::Duration, Ty::Duration) => true,
        (Ty::Bool, Ty::Bool)
        | (Ty::Text { .. }, Ty::Text { .. })
        | (Ty::Enum { .. }, Ty::Enum { .. })
        | (Ty::Currency, Ty::Currency) => equality,
        _ => false,
    };
    if ok { Ok(()) } else { Err(Fault::Code("type")) }
}

fn order(lhs: &Value, rhs: &Value) -> Result<Ordering> {
    match (lhs, rhs) {
        (Value::Int(_) | Value::Dec(_), Value::Int(_) | Value::Dec(_)) => {
            Ok(lhs.number()?.cmp(&rhs.number()?))
        }
        (Value::Bool(_), Value::Bool(_))
        | (Value::Text(_), Value::Text(_))
        | (Value::Enum(_), Value::Enum(_))
        | (Value::Date(_), Value::Date(_))
        | (Value::Instant(_), Value::Instant(_))
        | (Value::Duration(_), Value::Duration(_)) => Ok(lhs.cmp(rhs)),
        _ => Err(Fault::Code("type")),
    }
}

fn exact(value: &Value, ty: &Ty) -> Result<()> {
    let Some(scale) = ty.numeric_scale() else {
        return Ok(());
    };
    let dec = value.number()?;
    dec.validate_scaled()?;
    if dec.scale == scale {
        Ok(())
    } else {
        Err(Fault::Code("type"))
    }
}

fn member<'v>(item: &'v Value, name: &str) -> Result<&'v Value> {
    match item {
        Value::Record(fields) => fields.get(name).ok_or(Fault::Code("field")),
        _ => Err(Fault::Code("type")),
    }
}

fn member_ty<'t>(elem: &'t Ty, name: &str) -> Result<&'t Ty> {
    match elem {
        Ty::Record { members } => members.get(name).ok_or(Fault::Code("type")),
        _ => Err(Fault::Code("type")),
    }
}

pub(super) fn plan<'a>(
    list: u32,
    filter: Option<&TallyFilter>,
    measure: &TallyMeasure,
    out: &Ty,
    ty_of: impl Fn(u32) -> Result<&'a Ty>,
) -> Result<Plan> {
    let Ty::List { elem, max_len } = ty_of(list)? else {
        return Err(Fault::Code("type"));
    };
    let elem: &Ty = elem;
    let mut per_item = 1_u64;
    if let Some(f) = filter {
        let (lhs, rhs) = (member_ty(elem, &f.field)?, ty_of(f.rhs)?);
        comparable(f.cmp, lhs, rhs)?;
        per_item = per_item
            .saturating_add(type_weight(lhs))
            .saturating_add(type_weight(rhs));
    }
    let scale = match measure {
        TallyMeasure::Count {} if matches!(out, Ty::Int { .. }) => 0,
        TallyMeasure::SumCompare {
            field: name,
            cmp,
            rhs,
        } if matches!(out, Ty::Bool) => {
            let term = name
                .as_deref()
                .map_or(Ok(elem), |name| member_ty(elem, name))?;
            let scale = term.numeric_scale().ok_or(Fault::Code("type"))?;
            comparable(*cmp, term, ty_of(*rhs)?)?;
            per_item = per_item.saturating_add(1);
            scale
        }
        _ => return Err(Fault::Code("type")),
    };
    let len = u64::try_from((*max_len).min(MAX_LIST_ITEMS)).unwrap_or(u64::MAX);
    Ok(Plan {
        cost: len.saturating_mul(per_item),
        scale,
    })
}

pub(super) fn eval(
    list: u32,
    filter: Option<&TallyFilter>,
    measure: &TallyMeasure,
    out: &Ty,
    regs: &Registers,
    fuel: &mut u64,
) -> Result<Value> {
    let slot = |id: u32| regs.get(&id).ok_or(Fault::Code("unbound"));
    let Plan { cost, scale } = plan(list, filter, measure, out, |id| slot(id).map(|s| &s.ty))?;
    charge_units(fuel, cost)?;
    let xs = slot(list)?;
    let (Value::List(items), Ty::List { elem, .. }) = (&xs.value, &xs.ty) else {
        return Err(Fault::Code("type"));
    };
    let filter = filter
        .map(|f| -> Result<_> {
            let rhs = slot(f.rhs)?;
            exact(&rhs.value, &rhs.ty)?;
            Ok((f, member_ty(elem, &f.field)?, &rhs.value))
        })
        .transpose()?;
    if let TallyMeasure::SumCompare { rhs, .. } = measure {
        let rhs = slot(*rhs)?;
        exact(&rhs.value, &rhs.ty)?;
    }
    let (mut count, mut sum) = (0_i64, 0_i128);
    for item in items {
        if let Some((f, lhs_ty, rhs)) = filter {
            let lhs = member(item, &f.field)?;
            exact(lhs, lhs_ty)?;
            if !holds(f.cmp, order(lhs, rhs)?) {
                continue;
            }
        }
        count = count.checked_add(1).ok_or(Fault::Code("overflow"))?;
        if let TallyMeasure::SumCompare { field: name, .. } = measure {
            let term = match name {
                Some(name) => member(item, name)?.number()?,
                None => item.number()?,
            };
            term.validate_scaled()?;
            if term.scale != scale {
                return Err(Fault::Code("type"));
            }
            sum = sum
                .checked_add(term.mantissa)
                .ok_or(Fault::Code("overflow"))?;
        }
    }
    match measure {
        TallyMeasure::Count {} => Ok(Value::Int(count)),
        TallyMeasure::SumCompare { cmp, rhs, .. } => {
            let total = Dec {
                mantissa: sum,
                scale,
            };
            Ok(Value::Bool(holds(
                *cmp,
                total.cmp(&slot(*rhs)?.value.number()?),
            )))
        }
    }
}
