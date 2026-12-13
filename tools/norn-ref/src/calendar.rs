use crate::decimal::{Dec, MAX_SCALED_MANTISSA};
use crate::{Fault, Result};

const EPOCH: i32 = 719_162;
const MIN_DATE: i32 = -EPOCH;
const MAX_DATE: i32 = 2_932_896;
pub(crate) const DAY_NS: i128 = 86_400_000_000_000;
pub(crate) const SEC_NS: i128 = 1_000_000_000;
pub(crate) const MIN_INSTANT: i128 = -719_162_i128 * DAY_NS;
pub(crate) const MAX_INSTANT: i128 = (2_932_896_i128 + 1) * DAY_NS - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct LocalWallTime {
    pub year: i32,
    pub local_secs: i64,
    pub nanos: u32,
}

fn before_year(year: i32) -> i32 {
    let n = year - 1;
    365 * n + n / 4 - n / 100 + n / 400
}

fn before_year_proleptic(year: i64) -> i64 {
    let n = year - 1;
    365 * n + n.div_euclid(4) - n.div_euclid(100) + n.div_euclid(400)
}

pub(crate) fn is_leap_year(year: i64) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

pub(crate) fn month_len_proleptic(year: i64, month: i64) -> i64 {
    match month {
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub(crate) fn days_from_civil_proleptic(year: i64, month: i64, day: i64) -> i64 {
    let prior: i64 = (1..month).map(|m| month_len_proleptic(year, m)).sum();
    before_year_proleptic(year) + prior + day - 1 - i64::from(EPOCH)
}

fn month_len(year: i32, month: i32) -> i32 {
    match month {
        2 => before_year(year + 1) - before_year(year) - 337,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days(year: i32, month: i32, day: i32) -> Result<i32> {
    if !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=month_len(year, month)).contains(&day)
    {
        return Err(Fault::Code("date-overflow"));
    }
    let prior: i32 = (1..month).map(|m| month_len(year, m)).sum();
    Ok(before_year(year) + prior + day - 1 - EPOCH)
}

fn field(text: &str, width: usize) -> Result<i32> {
    if text.len() != width || !text.bytes().all(|c| c.is_ascii_digit()) {
        return Err(Fault::Code("date-overflow"));
    }
    text.parse().map_err(Fault::number("date-overflow"))
}

pub(crate) fn date(text: &str) -> Result<i32> {
    let (year, rest) = text.split_once('-').ok_or(Fault::Code("date-overflow"))?;
    let (month, day) = rest.split_once('-').ok_or(Fault::Code("date-overflow"))?;
    days(field(year, 4)?, field(month, 2)?, field(day, 2)?)
}

fn civil(date: i32) -> (i32, i32, i32) {
    let ordinal = date + EPOCH;
    let (mut lo, mut hi) = (1, 10000);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if before_year(mid) <= ordinal {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let mut day = ordinal - before_year(lo) + 1;
    let mut month = 1;
    while day > month_len(lo, month) {
        day -= month_len(lo, month);
        month += 1;
    }
    (lo, month, day)
}

pub(crate) fn format_date(date: i32) -> String {
    let (y, m, d) = civil(date);
    format!("{y:04}-{m:02}-{d:02}")
}

pub(crate) fn add_months(date: i32, months: i64, clamp: bool) -> Result<i32> {
    let (y, m, d) = civil(date);
    let offset = i64::from(y * 12 + m - 1)
        .checked_add(months)
        .ok_or(Fault::Code("date-overflow"))?;
    if !(12..120_000).contains(&offset) {
        return Err(Fault::Code("date-overflow"));
    }
    let offset = i32::try_from(offset).map_err(Fault::number("date-overflow"))?;
    let (year, month) = (offset / 12, 1 + offset % 12);
    days(
        year,
        month,
        if clamp {
            d.min(month_len(year, month))
        } else {
            d
        },
    )
}

pub(crate) fn days_between(from: i32, to: i32) -> i64 {
    i64::from(to) - i64::from(from)
}

pub(crate) const SECONDS_BETWEEN_SCALE: u8 = 9;

pub(crate) fn seconds_between(from: i128, to: i128) -> Result<Dec> {
    let mantissa = to.checked_sub(from).ok_or(Fault::Code("overflow"))?;
    if !(-MAX_SCALED_MANTISSA..=MAX_SCALED_MANTISSA).contains(&mantissa) {
        return Err(Fault::Code("overflow"));
    }
    Ok(Dec {
        mantissa,
        scale: SECONDS_BETWEEN_SCALE,
    })
}

pub(crate) fn add_days(date: i32, delta: i64) -> Result<i32> {
    let sum = i64::from(date)
        .checked_add(delta)
        .ok_or(Fault::Code("date-overflow"))?;
    if !(i64::from(MIN_DATE)..=i64::from(MAX_DATE)).contains(&sum) {
        return Err(Fault::Code("date-overflow"));
    }
    i32::try_from(sum).map_err(Fault::number("date-overflow"))
}

pub(crate) fn add_seconds(instant: i128, seconds: i64) -> Result<i128> {
    let delta = i128::from(seconds)
        .checked_mul(SEC_NS)
        .ok_or(Fault::Code("date-overflow"))?;
    let sum = instant
        .checked_add(delta)
        .ok_or(Fault::Code("date-overflow"))?;
    if !(MIN_INSTANT..=MAX_INSTANT).contains(&sum) {
        return Err(Fault::Code("date-overflow"));
    }
    Ok(sum)
}

fn parse_local_timestamp_inner(text: &str) -> Option<LocalWallTime> {
    let bytes = text.as_bytes();
    if !(19..=29).contains(&bytes.len())
        || !text.is_ascii()
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let slice = |range: std::ops::Range<usize>| text.get(range);
    let year = field(slice(0..4)?, 4).ok()?;
    let month = field(slice(5..7)?, 2).ok()?;
    let day = field(slice(8..10)?, 2).ok()?;
    let day_index = days(year, month, day).ok()?;
    let hour = field(slice(11..13)?, 2).ok()?;
    let minute = field(slice(14..16)?, 2).ok()?;
    let second = field(slice(17..19)?, 2).ok()?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let nanos = if bytes.len() > 19 {
        if bytes.get(19) != Some(&b'.') {
            return None;
        }
        let frac = text.get(20..)?;
        if !(1..=9).contains(&frac.len()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut value = 0_u32;
        for b in frac.bytes() {
            value = value * 10 + u32::from(b - b'0');
        }
        let pow = u32::try_from(9 - frac.len()).ok()?;
        value * 10_u32.pow(pow)
    } else {
        0
    };
    let local_secs = i64::from(day_index) * 86_400
        + i64::from(hour) * 3_600
        + i64::from(minute) * 60
        + i64::from(second);
    Some(LocalWallTime {
        year,
        local_secs,
        nanos,
    })
}

pub(crate) fn parse_local_timestamp(text: &str) -> Result<LocalWallTime> {
    parse_local_timestamp_inner(text).ok_or(Fault::Code("invalid-local-timestamp"))
}

fn hours_minutes(text: &str) -> Result<i32> {
    let (hh, mm) = text.split_once(':').ok_or(Fault::Code("instant"))?;
    let (hour, minute) = (field(hh, 2)?, field(mm, 2)?);
    if hour > 23 || minute > 59 {
        return Err(Fault::Code("instant"));
    }
    Ok(hour * 3600 + minute * 60)
}

pub(crate) fn instant(text: &str) -> Result<i128> {
    let (day, time) = text.split_once('T').ok_or(Fault::Code("instant"))?;
    let (time, offset) = if let Some(time) = time.strip_suffix('Z') {
        (time, 0)
    } else {
        let at = time.find(['+', '-']).ok_or(Fault::Code("instant"))?;
        let (time, zone) = time.split_at(at);
        let shift = hours_minutes(&zone[1..])?;
        (time, if zone.starts_with('-') { -shift } else { shift })
    };
    let (hm, seconds) = time.rsplit_once(':').ok_or(Fault::Code("instant"))?;
    let (seconds, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let secs = field(seconds, 2)?;
    if secs > 59
        || fraction.len() > 9
        || time.ends_with('.')
        || !fraction.bytes().all(|c| c.is_ascii_digit())
    {
        return Err(Fault::Code("instant"));
    }
    let ns: i128 = format!("{fraction:0<9}")
        .parse()
        .map_err(Fault::number("instant"))?;
    Ok(i128::from(date(day)?) * DAY_NS
        + i128::from(hours_minutes(hm)? + secs - offset) * 1_000_000_000
        + ns)
}

pub(crate) fn duration(text: &str) -> Result<i128> {
    if let Ok(n) = text.parse::<i128>() {
        return Ok(n);
    }
    let body = text.strip_prefix(['-', '+']).unwrap_or(text);
    let mut time = body.strip_prefix("PT").ok_or(Fault::Code("duration"))?;
    if time.is_empty() {
        return Err(Fault::Code("duration"));
    }
    let mut total = 0_u128;
    for (suffix, factor) in [
        ('H', 3_600_000_000_000_u128),
        ('M', 60_000_000_000),
        ('S', 1_000_000_000),
    ] {
        let Some((part, rest)) = time.split_once(suffix) else {
            continue;
        };
        let (whole, frac) = part.split_once('.').unwrap_or((part, ""));
        if whole.is_empty()
            || !whole.bytes().all(|c| c.is_ascii_digit())
            || part.ends_with('.')
            || (!frac.is_empty() && suffix != 'S')
            || frac.len() > 9
            || !frac.bytes().all(|c| c.is_ascii_digit())
        {
            return Err(Fault::Code("duration"));
        }
        let n: u128 = whole.parse().map_err(Fault::number("overflow"))?;
        let ns: u128 = format!("{frac:0<9}")
            .parse()
            .map_err(Fault::number("duration"))?;
        total = n
            .checked_mul(factor)
            .and_then(|v| total.checked_add(v))
            .and_then(|v| v.checked_add(ns))
            .ok_or(Fault::Code("overflow"))?;
        time = rest;
    }
    if !time.is_empty() {
        return Err(Fault::Code("duration"));
    }
    crate::decimal::signed(total, text.starts_with('-'))
}
