use crate::decimal::Rounding;
use crate::ir::{Literal, Pattern};
use crate::value::Value;
use crate::{Fault, Result, calendar};

pub(crate) fn literal(lit: &Literal) -> Result<Value> {
    Ok(match lit {
        Literal::Bool(b) => Value::Bool(*b),
        Literal::Int(n) => Value::Int(*n),
        Literal::Decimal(s) => Value::Dec(s.parse()?),
        Literal::Text(s) => Value::Text(s.clone()),
        Literal::Enum(s) => Value::Enum(s.clone()),
        Literal::Date(s) => Value::Date(calendar::date(s)?),
        Literal::None => Value::Option(None),
    })
}

pub(crate) fn unary(fun: &str, a: &Value) -> Result<Value> {
    Ok(match (fun, a) {
        ("not", Value::Bool(b)) => Value::Bool(!b),
        ("is-some", Value::Option(v)) => Value::Bool(v.is_some()),
        ("neg" | "abs", Value::Int(i)) => Value::Int(
            if fun == "neg" {
                i.checked_neg()
            } else {
                i.checked_abs()
            }
            .ok_or(Fault::Code("overflow"))?,
        ),
        ("neg" | "abs", Value::Dec(d)) => {
            let mut d = *d;
            let n = d.mantissa;
            d.mantissa = if fun == "neg" {
                n.checked_neg()
            } else {
                n.checked_abs()
            }
            .ok_or(Fault::Code("overflow"))?;
            Value::Dec(d)
        }
        ("len", Value::List(items)) => {
            Value::Int(i64::try_from(items.len()).map_err(Fault::number("overflow"))?)
        }
        ("len", Value::Text(s)) => {
            Value::Int(i64::try_from(s.len()).map_err(Fault::number("overflow"))?)
        }
        ("trim", Value::Text(s)) => Value::Text(s.trim().to_owned()),
        _ => return Err(Fault::Code("type")),
    })
}

pub(crate) fn binary(fun: &str, a: &Value, b: &Value) -> Result<Value> {
    if fun == "try-mul" {
        let (Value::Dec(left), Value::Dec(right)) = (a, b) else {
            return Err(Fault::Code("type"));
        };
        let out = left.try_mul(*right)?.map(|dec| Box::new(Value::Dec(dec)));
        return Ok(Value::Option(out));
    }
    if fun == "nearest-quotients" {
        let (Value::Dec(left), Value::Dec(right)) = (a, b) else {
            return Err(Fault::Code("type"));
        };
        let items = left.nearest_quotients(*right)?;
        return Ok(Value::List(items.into_iter().map(Value::Dec).collect()));
    }
    if matches!(fun, "add" | "sub" | "mul") {
        let d = a.number()?.arithmetic(b.number()?, fun)?;
        return if matches!((a, b), (Value::Int(_), Value::Int(_))) {
            Ok(Value::Int(
                i64::try_from(d.mantissa).map_err(Fault::number("overflow"))?,
            ))
        } else {
            Ok(Value::Dec(d))
        };
    }
    if matches!(fun, "and" | "or") {
        let (a, b) = (a.boolean()?, b.boolean()?);
        return Ok(Value::Bool(if fun == "and" { a && b } else { a || b }));
    }
    let order = if let (Ok(x), Ok(y)) = (a.number(), b.number()) {
        x.cmp(&y)
    } else if std::mem::discriminant(a) == std::mem::discriminant(b) {
        a.cmp(b)
    } else {
        return Err(Fault::Code("type"));
    };
    Ok(match fun {
        "min" => if order.is_gt() { b } else { a }.clone(),
        "max" => if order.is_lt() { b } else { a }.clone(),
        "eq" => Value::Bool(order.is_eq()),
        "ne" => Value::Bool(!order.is_eq()),
        "gt" => Value::Bool(order.is_gt()),
        "ge" => Value::Bool(!order.is_lt()),
        "lt" => Value::Bool(order.is_lt()),
        "le" => Value::Bool(!order.is_gt()),
        _ => return Err(Fault::Code("operator")),
    })
}

pub(crate) fn matches(pat: &Pattern, v: &Value) -> Result<bool> {
    Ok(match (pat, v) {
        (Pattern::Wild, _) => true,
        (Pattern::Bool { value }, Value::Bool(x)) => x == value,
        (Pattern::IntRange { lo, hi }, Value::Int(x)) => lo <= x && x <= hi,
        (Pattern::DecInterval { scale, lo, hi }, Value::Dec(d)) => {
            let lo = lo
                .parse::<crate::decimal::Dec>()?
                .rescale(*scale, Rounding::Refuse)?;
            let hi = hi
                .parse::<crate::decimal::Dec>()?
                .rescale(*scale, Rounding::Refuse)?;
            (lo..=hi).contains(d)
        }
        (Pattern::EnumIn { values }, Value::Enum(s))
        | (Pattern::TextIn { values }, Value::Text(s)) => values.contains(s),
        (Pattern::None, Value::Option(v)) => v.is_none(),
        (Pattern::Some { inner }, Value::Option(Some(v))) => matches(inner, v)?,
        (Pattern::Some { .. }, Value::Option(None)) => false,
        _ => return Err(Fault::Code("type")),
    })
}
