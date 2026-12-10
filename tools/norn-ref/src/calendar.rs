use crate::{Fault, Result};

const EPOCH: i32 = 719_162;
pub(crate) const DAY_NS: i128 = 86_400_000_000_000;

fn before_year(year: i32) -> i32 {
    let n = year - 1;
    365 * n + n / 4 - n / 100 + n / 400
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
    text.parse().map_err(|_| Fault::Code("date-overflow"))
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
    let offset = i32::try_from(offset).map_err(|_| Fault::Code("date-overflow"))?;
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
        .map_err(|_| Fault::Code("instant"))?;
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
        let n: u128 = whole.parse().map_err(|_| Fault::Code("overflow"))?;
        let ns: u128 = format!("{frac:0<9}")
            .parse()
            .map_err(|_| Fault::Code("duration"))?;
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
