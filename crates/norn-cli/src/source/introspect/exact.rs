pub(super) const MAX_SCALE: u32 = 12;
pub(super) const MAX_INT_DIGITS: u32 = 15;
pub(super) const SAFE_INT: i128 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Dec {
    pub units: i128,
    pub scale: u32,
}

impl Dec {
    pub(super) fn at(self, scale: u32) -> Option<i128> {
        let shift = scale.checked_sub(self.scale)?;
        self.units.checked_mul(10_i128.checked_pow(shift)?)
    }
}

pub(super) fn parse_int(text: &str) -> Option<i128> {
    let value = parse_dec(text)?;
    (value.scale == 0 && (-SAFE_INT..=SAFE_INT).contains(&value.units)).then_some(value.units)
}

pub(super) fn parse_dec(text: &str) -> Option<Dec> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(body) => (true, body),
        None => (false, text),
    };
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    if whole.is_empty()
        || (whole.len() > 1 && whole.starts_with('0'))
        || (body.contains('.') && fraction.is_empty())
    {
        return None;
    }
    let whole_digits = u32::try_from(whole.len()).ok()?;
    let scale = u32::try_from(fraction.len()).ok()?;
    if whole_digits > MAX_INT_DIGITS || scale > MAX_SCALE {
        return None;
    }
    let mut units = 0_i128;
    for byte in whole.bytes().chain(fraction.bytes()) {
        let digit = i128::from(char::from(byte).to_digit(10)?);
        units = units.checked_mul(10)?.checked_add(digit)?;
    }
    Some(Dec {
        units: if negative {
            units.checked_neg()?
        } else {
            units
        },
        scale,
    })
}

fn digits(bytes: &[u8], start: usize, len: usize) -> Option<i128> {
    let slice = bytes.get(start..start.checked_add(len)?)?;
    slice.iter().try_fold(0_i128, |acc, byte| {
        let digit = i128::from(char::from(*byte).to_digit(10)?);
        acc.checked_mul(10)?.checked_add(digit)
    })
}

fn days_from_civil(year: i128, month: i128, day: i128) -> Option<i128> {
    let year = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = year.checked_div_euclid(400)?;
    let yoe = year.checked_sub(era.checked_mul(400)?)?;
    let shifted = if month > 2 {
        month.checked_sub(3)?
    } else {
        month.checked_add(9)?
    };
    let doy = shifted
        .checked_mul(153)?
        .checked_add(2)?
        .checked_div(5)?
        .checked_add(day)?
        .checked_sub(1)?;
    let doe = yoe
        .checked_mul(365)?
        .checked_add(yoe.checked_div(4)?)?
        .checked_sub(yoe.checked_div(100)?)?
        .checked_add(doy)?;
    era.checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)
}

fn month_days(year: i128, month: i128) -> Option<i128> {
    let leap =
        year.checked_rem(4)? == 0 && (year.checked_rem(100)? != 0 || year.checked_rem(400)? == 0);
    match month {
        2 if leap => Some(29),
        2 => Some(28),
        4 | 6 | 9 | 11 => Some(30),
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        _ => None,
    }
}

fn date_prefix(bytes: &[u8]) -> Option<i128> {
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let (year, month, day) = (
        digits(bytes, 0, 4)?,
        digits(bytes, 5, 2)?,
        digits(bytes, 8, 2)?,
    );
    (1..=month_days(year, month)?)
        .contains(&day)
        .then_some(())?;
    days_from_civil(year, month, day)
}

pub(super) fn date_key(text: &str) -> Option<i128> {
    let bytes = text.as_bytes();
    (bytes.len() == 10).then_some(())?;
    date_prefix(bytes)
}

pub(super) fn instant_key(text: &str) -> Option<i128> {
    let bytes = text.as_bytes();
    let days = date_prefix(bytes)?;
    if !matches!(bytes.get(10), Some(b'T' | b' ')) || bytes.get(13) != Some(&b':') {
        return None;
    }
    let (hour, minute) = (digits(bytes, 11, 2)?, digits(bytes, 14, 2)?);
    let mut at = 16_usize;
    let mut second = 0_i128;
    let mut nanos = 0_i128;
    if bytes.get(at) == Some(&b':') {
        second = digits(bytes, 17, 2)?;
        at = 19;
        if bytes.get(at) == Some(&b'.') {
            let mut places = 0_u32;
            at = at.checked_add(1)?;
            while let Some(digit) = bytes.get(at).and_then(|b| char::from(*b).to_digit(10)) {
                places = places.checked_add(1)?;
                (places <= 9).then_some(())?;
                nanos = nanos.checked_mul(10)?.checked_add(i128::from(digit))?;
                at = at.checked_add(1)?;
            }
            (places > 0).then_some(())?;
            nanos = nanos.checked_mul(10_i128.checked_pow(9_u32.checked_sub(places)?)?)?;
        }
    }
    let offset = match bytes.get(at..)? {
        [] | [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), rest @ ..] if rest.len() == 5 && rest.get(2) == Some(&b':') => {
            let (hours, minutes) = (digits(rest, 0, 2)?, digits(rest, 3, 2)?);
            (hours < 24 && minutes < 60).then_some(())?;
            let minutes = hours.checked_mul(60)?.checked_add(minutes)?;
            if *sign == b'-' {
                minutes.checked_neg()?
            } else {
                minutes
            }
        }
        _ => return None,
    };
    (hour < 24 && minute < 60 && second < 61).then_some(())?;
    let minutes = days
        .checked_mul(1440)?
        .checked_add(hour.checked_mul(60)?)?
        .checked_add(minute)?
        .checked_sub(offset)?;
    minutes
        .checked_mul(60)?
        .checked_add(second)?
        .checked_mul(1_000_000_000)?
        .checked_add(nanos)
}

pub(super) fn at_least(part: u32, whole: u32, percent: u64) -> bool {
    u64::from(part).saturating_mul(100) >= u64::from(whole).saturating_mul(percent)
}
