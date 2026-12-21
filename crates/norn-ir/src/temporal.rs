use crate::calendar::{civil_from_days, days_from_civil};

const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i128 = 86_400;

pub const INSTANT_MIN_NANOS: i128 = -62_135_596_800_000_000_000;

pub const INSTANT_MAX_NANOS: i128 = 253_402_300_799_999_999_999;

#[must_use]
pub fn parse_instant_nanos(text: &str) -> Option<i128> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || !matches!(bytes.get(10), Some(b'T' | b't')) {
        return None;
    }
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let year = i64::try_from(digits(text.get(..4)?)?).ok()?;
    let month = u32::try_from(digits(text.get(5..7)?)?).ok()?;
    let day = u32::try_from(digits(text.get(8..10)?)?).ok()?;
    let days = days_from_civil(year, month, day)?;
    if year == 0 || civil_from_days(days)? != (year, month, day) {
        return None;
    }
    if bytes.get(13) != Some(&b':') || bytes.get(16) != Some(&b':') {
        return None;
    }
    let hour = digits(text.get(11..13)?)?;
    let minute = digits(text.get(14..16)?)?;
    let second = digits(text.get(17..19)?)?;
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..60).contains(&second) {
        return None;
    }
    let rest = text.get(19..)?;
    let (frac_nanos, tz) = if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if digits_len == 0 || digits_len > 9 {
            return None;
        }
        let frac: i128 = after_dot.get(..digits_len)?.parse().ok()?;
        let scale = 10_i128.checked_pow(u32::try_from(9_usize.checked_sub(digits_len)?).ok()?)?;
        (frac.checked_mul(scale)?, after_dot.get(digits_len..)?)
    } else {
        (0_i128, rest)
    };
    let offset_secs: i128 = if tz == "Z" || tz == "z" {
        0
    } else if tz.len() == 6 && tz.as_bytes().get(3) == Some(&b':') {
        if tz == "-00:00" {
            return None;
        }
        let sign: i128 = if tz.starts_with('+') {
            1
        } else if tz.starts_with('-') {
            -1
        } else {
            return None;
        };
        let oh = digits(tz.get(1..3)?)?;
        let om = digits(tz.get(4..6)?)?;
        if !(0..24).contains(&oh) || !(0..60).contains(&om) {
            return None;
        }
        sign.checked_mul(oh.checked_mul(3600)?.checked_add(om.checked_mul(60)?)?)?
    } else {
        return None;
    };
    let utc_secs = i128::from(days)
        .checked_mul(SECS_PER_DAY)?
        .checked_add(hour.checked_mul(3600)?)?
        .checked_add(minute.checked_mul(60)?)?
        .checked_add(second)?
        .checked_sub(offset_secs)?;
    let nanos = utc_secs
        .checked_mul(NANOS_PER_SEC)?
        .checked_add(frac_nanos)?;
    (INSTANT_MIN_NANOS..=INSTANT_MAX_NANOS)
        .contains(&nanos)
        .then_some(nanos)
}

#[must_use]
pub fn parse_duration_nanos(text: &str) -> Option<i128> {
    if let Ok(raw) = text.parse::<i128>() {
        return Some(raw);
    }
    let (sign, body) = if let Some(rest) = text.strip_prefix('-') {
        (-1_i128, rest)
    } else if let Some(rest) = text.strip_prefix('+') {
        (1_i128, rest)
    } else {
        (1_i128, text)
    };
    let mut rest = body.strip_prefix("PT")?;
    if rest.is_empty() {
        return None;
    }
    let mut total: i128 = 0;
    if let Some((hours, after)) = rest.split_once('H') {
        let h = digits(hours)?;
        total = total.checked_add(h.checked_mul(3600)?.checked_mul(NANOS_PER_SEC)?)?;
        rest = after;
    }
    if let Some((mins, after)) = rest.split_once('M') {
        let m = digits(mins)?;
        total = total.checked_add(m.checked_mul(60)?.checked_mul(NANOS_PER_SEC)?)?;
        rest = after;
    }
    if !rest.is_empty() {
        let secs = rest.strip_suffix('S')?;
        let (whole, frac_nanos) = if let Some((w, f)) = secs.split_once('.') {
            if f.is_empty() || f.len() > 9 || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let frac: i128 = f.parse().ok()?;
            let scale = 10_i128.checked_pow(u32::try_from(9_usize.checked_sub(f.len())?).ok()?)?;
            (digits(w)?, frac.checked_mul(scale)?)
        } else {
            (digits(secs)?, 0)
        };
        total = total
            .checked_add(whole.checked_mul(NANOS_PER_SEC)?)?
            .checked_add(frac_nanos)?;
    }
    sign.checked_mul(total)
}

fn digits(text: &str) -> Option<i128> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}
