#![doc = " Inclusive nearest-quotient rounding, retaining both sides of ties."]
use super::{Abs, Dec, Fault, MAX_MANTISSA, Value};
pub(super) fn range(a: &Abs, b: &Abs) -> Result<(Abs, u64), String> {
    let (
        Abs::Dec { scale, unit, .. },
        Abs::Dec {
            scale: other,
            unit: right,
            ..
        },
    ) = (a, b)
    else {
        return Err("nearest-quotients requires decimals".into());
    };
    if scale != other || unit != right {
        return Err("nearest-quotients requires equal scales and units".into());
    }
    let elem = Abs::Dec {
        scale: *scale,
        unit: None,
        lo: -MAX_MANTISSA,
        hi: MAX_MANTISSA,
    };
    Ok((
        Abs::List {
            max_len: 2,
            elem: Box::new(elem),
        },
        u64::from(*scale),
    ))
}

#[doc = " Nearest representable quotients at the common operand scale. Each digit"]
#[doc = " step divides a remainder smaller than a 96-bit divisor times ten. This"]
#[doc = " avoids materializing a scaled dividend of up to 190 bits."]
pub(super) fn nearest(a: Dec, b: Dec) -> Result<Value, Fault> {
    let divisor = b.mantissa().saturating_abs();
    if divisor == 0 {
        return Ok(Value::List(Vec::new()));
    }
    let split = |v: i128| {
        v.checked_div(divisor)
            .zip(v.checked_rem(divisor))
            .ok_or(Fault::Shape)
    };
    let (mut q, mut r) = split(a.mantissa().saturating_abs())?;
    for _ in 0..a.scale() {
        let (digit, rem) = split(r.saturating_mul(10))?;
        q = q.saturating_mul(10).saturating_add(digit);
        if q > MAX_MANTISSA {
            return Ok(Value::List(Vec::new()));
        }
        r = rem;
    }
    let negative = a.mantissa().is_negative() != b.mantissa().is_negative();
    let candidate = |m: i128| {
        Dec::new(if negative { m.saturating_neg() } else { m }, a.scale())
            .map(Value::Dec)
            .ok_or(Fault::Shape)
    };
    let mut results = Vec::with_capacity(2);
    let twice = r.saturating_mul(2);
    if twice <= divisor {
        results.push(candidate(q)?);
    }
    if twice >= divisor && q < MAX_MANTISSA {
        results.push(candidate(q.saturating_add(1))?);
    }
    if negative {
        results.reverse();
    }
    Ok(Value::List(results))
}
