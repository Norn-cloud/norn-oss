use crate::decimal::{Dec, MAX_SCALED_MANTISSA};
use crate::{Fault, Result, ensure};

const EPOCH: i32 = 719_162;
const MIN_DATE: i32 = -EPOCH;
const MAX_DATE: i32 = 2_932_896;
pub(crate) const DAY_NS: i128 = 86_400_000_000_000;
pub(crate) const SEC_NS: i128 = 1_000_000_000;
pub(crate) const MIN_INSTANT: i128 = -719_162_i128 * DAY_NS;
pub(crate) const MAX_INSTANT: i128 = (2_932_896_i128 + 1) * DAY_NS - 1;
const DO: Fault = Fault::Code("date-overflow");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct LocalWallTime {
    pub year: i32,
    pub local_secs: i64,
    pub nanos: u32,
}

fn before_year(year: i64) -> i64 {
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
    before_year(year) + prior + day - 1 - i64::from(EPOCH)
}

fn days(year: i32, month: i32, day: i32) -> Result<i32> {
    let (y, m, d) = (i64::from(year), i64::from(month), i64::from(day));
    ensure(
        (1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=month_len_proleptic(y, m)).contains(&d),
        "date-overflow",
    )?;
    i32::try_from(days_from_civil_proleptic(y, m, d)).map_err(Fault::number("date-overflow"))
}

fn field(text: &str, width: usize) -> Result<i32> {
    ensure(
        text.len() == width && text.bytes().all(|c| c.is_ascii_digit()),
        "date-overflow",
    )?;
    text.parse().map_err(Fault::number("date-overflow"))
}

pub(crate) fn date(text: &str) -> Result<i32> {
    let (year, rest) = text.split_once('-').ok_or(DO)?;
    let (month, day) = rest.split_once('-').ok_or(DO)?;
    days(field(year, 4)?, field(month, 2)?, field(day, 2)?)
}

fn civil(date: i32) -> (i32, i32, i32) {
    let ordinal = i64::from(date) + i64::from(EPOCH);
    let (mut lo, mut hi) = (1_i64, 10_000_i64);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if before_year(mid) <= ordinal {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let (mut day, mut month) = (ordinal - before_year(lo) + 1, 1_i64);
    while day > month_len_proleptic(lo, month) {
        day -= month_len_proleptic(lo, month);
        month += 1;
    }
    (lo as i32, month as i32, day as i32)
}

pub(crate) fn format_date(date: i32) -> String {
    let (y, m, d) = civil(date);
    format!("{y:04}-{m:02}-{d:02}")
}

pub(crate) fn add_months(date: i32, months: i64, clamp: bool) -> Result<i32> {
    let (y, m, d) = civil(date);
    let off = i64::from(y * 12 + m - 1).checked_add(months).ok_or(DO)?;
    ensure((12..120_000).contains(&off), "date-overflow")?;
    let off = i32::try_from(off).map_err(Fault::number("date-overflow"))?;
    let (year, month) = (off / 12, 1 + off % 12);
    let max_d = month_len_proleptic(i64::from(year), i64::from(month)) as i32;
    days(year, month, if clamp { d.min(max_d) } else { d })
}

pub(crate) fn days_between(from: i32, to: i32) -> i64 {
    i64::from(to) - i64::from(from)
}

pub(crate) fn seconds_between(from: i128, to: i128) -> Result<Dec> {
    let mantissa = to.checked_sub(from).ok_or(Fault::Code("overflow"))?;
    ensure(
        (-MAX_SCALED_MANTISSA..=MAX_SCALED_MANTISSA).contains(&mantissa),
        "overflow",
    )?;
    Ok(Dec { mantissa, scale: 9 })
}

pub(crate) fn add_days(date: i32, delta: i64) -> Result<i32> {
    let sum = i64::from(date).checked_add(delta).ok_or(DO)?;
    ensure(
        (i64::from(MIN_DATE)..=i64::from(MAX_DATE)).contains(&sum),
        "date-overflow",
    )?;
    i32::try_from(sum).map_err(Fault::number("date-overflow"))
}

pub(crate) fn add_seconds(instant: i128, seconds: i64) -> Result<i128> {
    let delta = i128::from(seconds).checked_mul(SEC_NS).ok_or(DO)?;
    let sum = instant.checked_add(delta).ok_or(DO)?;
    ensure((MIN_INSTANT..=MAX_INSTANT).contains(&sum), "date-overflow")?;
    Ok(sum)
}

fn parse_frac_ns(frac: &str) -> Option<u32> {
    (frac.len() <= 9 && frac.bytes().all(|b| b.is_ascii_digit())).then(|| {
        let val = frac
            .bytes()
            .fold(0_u32, |acc, b| acc * 10 + u32::from(b - b'0'));
        val * 10_u32.pow((9 - frac.len()) as u32)
    })
}

fn hours_minutes(text: &str) -> Result<i32> {
    let (hh, mm) = text.split_once(':').ok_or(Fault::Code("instant"))?;
    let (h, m) = (field(hh, 2)?, field(mm, 2)?);
    ensure(h <= 23 && m <= 59, "instant")?;
    Ok(h * 3_600 + m * 60)
}

fn parse_time_of_day(time: &str) -> Result<(&str, i32, u32)> {
    let (hm, sec_frac) = time.rsplit_once(':').ok_or(Fault::Code("instant"))?;
    let (secs_s, frac) = sec_frac.split_once('.').unwrap_or((sec_frac, ""));
    let secs = field(secs_s, 2)?;
    ensure(secs <= 59 && !sec_frac.ends_with('.'), "instant")?;
    let ns = parse_frac_ns(frac).ok_or(Fault::Code("instant"))?;
    Ok((hm, secs, ns))
}

pub(crate) fn parse_local_timestamp(text: &str) -> Result<LocalWallTime> {
    let err = |_| Fault::Code("invalid-local-timestamp");
    let (day, time) = text
        .split_once('T')
        .ok_or(Fault::Code("invalid-local-timestamp"))?;
    let day_index = date(day).map_err(err)?;
    let year = field(&day[..4], 4).map_err(err)?;
    let (hm, secs, nanos) = parse_time_of_day(time).map_err(err)?;
    let hm_secs = hours_minutes(hm).map_err(err)?;
    Ok(LocalWallTime {
        year,
        local_secs: i64::from(day_index) * 86_400 + i64::from(hm_secs + secs),
        nanos,
    })
}

pub(crate) fn instant(text: &str) -> Result<i128> {
    let (day, time) = text.split_once('T').ok_or(Fault::Code("instant"))?;
    let (time, offset) = if let Some(t) = time.strip_suffix('Z') {
        (t, 0)
    } else {
        let (t, z) = time.split_at(time.find(['+', '-']).ok_or(Fault::Code("instant"))?);
        let shift = hours_minutes(&z[1..])?;
        (t, if z.starts_with('-') { -shift } else { shift })
    };
    let (hm, secs, ns) = parse_time_of_day(time)?;
    Ok(i128::from(date(day)?) * DAY_NS
        + i128::from(hours_minutes(hm)? + secs - offset) * SEC_NS
        + i128::from(ns))
}

pub(crate) fn duration(text: &str) -> Result<i128> {
    if let Ok(n) = text.parse::<i128>() {
        return Ok(n);
    }
    let body = text.strip_prefix(['-', '+']).unwrap_or(text);
    let mut time = body.strip_prefix("PT").ok_or(Fault::Code("duration"))?;
    ensure(!time.is_empty(), "duration")?;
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
        ensure(
            !whole.is_empty()
                && whole.bytes().all(|c| c.is_ascii_digit())
                && !part.ends_with('.')
                && (frac.is_empty() || suffix == 'S'),
            "duration",
        )?;
        let n: u128 = whole.parse().map_err(Fault::number("overflow"))?;
        let ns = u128::from(parse_frac_ns(frac).ok_or(Fault::Code("duration"))?);
        total = n
            .checked_mul(factor)
            .and_then(|v| total.checked_add(v))
            .and_then(|v| v.checked_add(ns))
            .ok_or(Fault::Code("overflow"))?;
        time = rest;
    }
    ensure(time.is_empty(), "duration")?;
    crate::decimal::signed(total, text.starts_with('-'))
}
