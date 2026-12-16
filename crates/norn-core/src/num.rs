#![doc = " Exact fixed-scale arithmetic on `i128` mantissas, shared by the analyzer"]
#![doc = " (on interval endpoints) and the evaluator (on values), so both agree on"]
#![doc = " every overflow, zero divisor and rounding site."]

use std::cmp::Ordering;

use norn_ir::Rounding;
pub(crate) use norn_ir::rounding::floor_ceil;
use norn_ir::rounding::round_div;
use norn_ir::v2::core::TrapKind;

#[doc = " The largest fraction-digit count a decimal may carry."]
pub const MAX_SCALE: u8 = 28;

#[doc = " The largest decimal mantissa magnitude: `2^96 - 1`."]
pub const MAX_MANTISSA: i128 = 79_228_162_514_264_337_593_543_950_335;

#[doc = " A mantissa at a scale: the number `m / 10^s`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Num {
    pub(crate) m: i128,
    pub(crate) s: u8,
}

#[doc = " A checked arithmetic operator over aligned operands."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arith {
    Add,
    Sub,
    Mul,
    Min,
    Max,
}

#[doc = " Exact powers of 10 from `10^0` through `10^38` (every power fitting in `i128`)."]
const POW10: [i128; 39] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
    10_000_000_000_000,
    100_000_000_000_000,
    1_000_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000,
    1_000_000_000_000_000_000,
    10_000_000_000_000_000_000,
    100_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000_000_000_000_000,
];

#[inline]
pub(crate) fn pow10(exp: u8) -> Option<i128> {
    POW10.get(usize::from(exp)).copied()
}

#[inline]
pub(crate) fn bounded(m: Option<i128>) -> Result<i128, TrapKind> {
    match m {
        Some(value) if (-MAX_MANTISSA..=MAX_MANTISSA).contains(&value) => Ok(value),
        Some(_) | None => Err(TrapKind::Overflow),
    }
}

#[doc = " `m` at scale `from`, re-expressed exactly at the larger scale `to`."]
#[inline]
pub(crate) fn upscale(m: i128, from: u8, to: u8) -> Result<i128, TrapKind> {
    if from == to {
        return bounded(Some(m));
    }
    let diff = to.checked_sub(from).ok_or(TrapKind::RoundingRequired)?;
    bounded(pow10(diff).and_then(|factor| m.checked_mul(factor)))
}

#[doc = " `a op b` at the common scale (`Mul`: the scale sum)."]
pub(crate) fn arith(op: Arith, lhs: Num, rhs: Num) -> Result<Num, TrapKind> {
    if op == Arith::Mul {
        let scale = lhs.s.checked_add(rhs.s).ok_or(TrapKind::Overflow)?;
        if scale > MAX_SCALE {
            return Err(TrapKind::Overflow);
        }
        return Ok(Num {
            m: bounded(lhs.m.checked_mul(rhs.m))?,
            s: scale,
        });
    }
    let scale = lhs.s.max(rhs.s);
    let left = upscale(lhs.m, lhs.s, scale)?;
    let right = upscale(rhs.m, rhs.s, scale)?;
    let out = match op {
        Arith::Add => bounded(left.checked_add(right))?,
        Arith::Sub => bounded(left.checked_sub(right))?,
        Arith::Min => left.min(right),
        Arith::Max | Arith::Mul => left.max(right),
    };
    Ok(Num { m: out, s: scale })
}

#[doc = " The exact order of two numbers at any scales."]
#[inline]
pub(crate) fn compare(a: Num, b: Num) -> Option<Ordering> {
    if a.s == b.s && a.s <= MAX_SCALE {
        return Some(a.m.cmp(&b.m));
    }
    Some(key(a)?.cmp(&key(b)?))
}

fn key(n: Num) -> Option<(i128, i128)> {
    let unit = pow10(n.s)?;
    let whole = n.m.checked_div_euclid(unit)?;
    let frac = n.m.checked_rem_euclid(unit)?;
    let spread = pow10(MAX_SCALE.checked_sub(n.s)?)?;
    Some((whole, frac.checked_mul(spread)?))
}

#[doc = " The scaled numerator and denominator of `num / den` quantized to `scale`."]
pub(crate) fn div_operands(num: Num, den: Num, scale: u8) -> Result<(i128, i128), TrapKind> {
    let target = scale.checked_add(den.s).ok_or(TrapKind::Overflow)?;
    let raise = |m: i128, by: u8| {
        pow10(by)
            .and_then(|factor| m.checked_mul(factor))
            .ok_or(TrapKind::Overflow)
    };
    match target.checked_sub(num.s) {
        Some(up) => Ok((raise(num.m, up)?, den.m)),
        None => Ok((num.m, raise(den.m, num.s.saturating_sub(target))?)),
    }
}

#[doc = " `num / den` quantized to `scale` digits by `mode`."]
pub(crate) fn div(num: Num, den: Num, scale: u8, mode: Rounding) -> Result<i128, TrapKind> {
    if den.m == 0 {
        return Err(TrapKind::DivByZero);
    }
    let (n, d) = div_operands(num, den, scale)?;
    bounded(Some(round_div(n, d, mode)?))
}

#[doc = " `m` at scale `from` re-expressed at scale `to`, rounding by `mode` when"]
#[doc = " `to` is smaller."]
pub(crate) fn rescale(m: i128, from: u8, to: u8, mode: Rounding) -> Result<i128, TrapKind> {
    match from.checked_sub(to) {
        None | Some(0) => upscale(m, from, to),
        Some(drop) => {
            let unit = pow10(drop).ok_or(TrapKind::Overflow)?;
            round_div(m, unit, mode)
        }
    }
}

#[doc = " Parse a canonical decimal literal at exactly `scale` digits; `None` when it"]
#[doc = " is malformed, has more fraction digits than `scale`, or exceeds the bound."]
pub(crate) fn parse_at(text: &str, scale: u8) -> Option<i128> {
    if scale > MAX_SCALE {
        return None;
    }
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if digits.ends_with('.') {
        return None;
    }
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let frac_len = u8::try_from(frac.len()).ok()?;
    let pad = scale.checked_sub(frac_len)?;
    let mut m: i128 = 0;
    for byte in whole.bytes().chain(frac.bytes()) {
        let digit = i128::from(byte.checked_sub(b'0')?);
        m = m.checked_mul(10)?.checked_add(digit)?;
    }
    let m = bounded(pow10(pad).and_then(|f| m.checked_mul(f))).ok()?;
    if negative { m.checked_neg() } else { Some(m) }
}

#[doc = " Format `m` at scale `s` into a stack `[u8; 48]` buffer with zero heap"]
#[doc = " allocations (valid for all `s <= MAX_SCALE` and any `i128` mantissa)."]
pub(crate) fn format_dec_to_buf(m: i128, s: u8, buf: &mut [u8; 48]) -> &str {
    let negative = m < 0;
    let mut mag = m.unsigned_abs();
    let mut digits = [0_u8; 40];
    let mut dstart = digits.len();
    if mag == 0 {
        dstart = dstart.saturating_sub(1);
        if let Some(slot) = digits.get_mut(dstart) {
            *slot = b'0';
        }
    } else {
        while mag > u128::from(u64::MAX) {
            let rem = mag.checked_rem(10).unwrap_or(0);
            mag = mag.checked_div(10).unwrap_or(0);
            dstart = dstart.saturating_sub(1);
            if let Some(slot) = digits.get_mut(dstart) {
                *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
            }
        }
        if let Ok(mut small) = u64::try_from(mag) {
            while small > 0 {
                let rem = small.checked_rem(10).unwrap_or(0);
                small = small.checked_div(10).unwrap_or(0);
                dstart = dstart.saturating_sub(1);
                if let Some(slot) = digits.get_mut(dstart) {
                    *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
                }
            }
        }
    }

    let dlen = digits.len().saturating_sub(dstart);
    let width = usize::from(s);
    let mut out = 0_usize;
    let push_byte = |buf: &mut [u8; 48], out: &mut usize, byte: u8| {
        if let Some(slot) = buf.get_mut(*out) {
            *slot = byte;
            *out = out.saturating_add(1);
        }
    };
    let push_slice = |buf: &mut [u8; 48], out: &mut usize, src: &[u8]| {
        let end = out.saturating_add(src.len());
        if let Some(dst) = buf.get_mut(*out..end) {
            dst.copy_from_slice(src);
            *out = end;
        }
    };

    if negative {
        push_byte(buf, &mut out, b'-');
    }
    if width == 0 {
        if let Some(src) = digits.get(dstart..) {
            push_slice(buf, &mut out, src);
        }
    } else if dlen > width {
        let split = dstart.saturating_add(dlen.saturating_sub(width));
        if let Some(whole) = digits.get(dstart..split) {
            push_slice(buf, &mut out, whole);
        }
        push_byte(buf, &mut out, b'.');
        if let Some(frac) = digits.get(split..) {
            push_slice(buf, &mut out, frac);
        }
    } else {
        push_byte(buf, &mut out, b'0');
        push_byte(buf, &mut out, b'.');
        for _ in 0..width.saturating_sub(dlen) {
            push_byte(buf, &mut out, b'0');
        }
        if let Some(src) = digits.get(dstart..) {
            push_slice(buf, &mut out, src);
        }
    }

    buf.get(..out)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .unwrap_or("0")
}

#[doc = " The canonical decimal text of `m` at scale `s`."]
#[allow(
    dead_code,
    reason = "Display uses zero-alloc format_dec_to_buf; format_dec kept for callers needing String"
)]
pub(crate) fn format_dec(m: i128, s: u8) -> String {
    if usize::from(s) <= 44 {
        let mut buf = [0_u8; 48];
        return format_dec_to_buf(m, s, &mut buf).to_owned();
    }
    let digits = m.unsigned_abs().to_string();
    let sign = if m < 0 { "-" } else { "" };
    let width = usize::from(s);
    let padded = format!("{digits:0>len$}", len = width.saturating_add(1));
    let split = padded.len().saturating_sub(width);
    let (whole, frac) = padded.split_at(split);
    format!("{sign}{whole}.{frac}")
}
