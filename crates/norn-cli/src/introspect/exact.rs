use serde::Serialize;

pub(super) const MAX_SCALE: u32 = 12;
pub(super) const MAX_INT_DIGITS: u32 = 15;
pub(super) const SAFE_INT: i128 = 9_007_199_254_740_991;
const MIN_YEAR: i128 = 1900;
const MAX_YEAR: i128 = 2100;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DateFormat {
    IsoYmd,
    CompactYmd,
    SlashYmd,
    SlashMdy,
    SlashDmy,
    Rfc3339,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DateInference {
    Resolved {
        format: DateFormat,
        is_instant: bool,
    },
    AmbiguousSlashOrder,
    MixedFormats,
    None,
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

fn format_dec(units: i128, scale: u32) -> String {
    if scale == 0 {
        return units.to_string();
    }
    let sign = if units < 0 { "-" } else { "" };
    let abs = units.unsigned_abs();
    let Some(divisor) = 10_u128.checked_pow(scale) else {
        return units.to_string();
    };
    let whole = abs.checked_div(divisor).unwrap_or(0);
    let frac = abs.checked_rem(divisor).unwrap_or(0);
    let width = usize::try_from(scale).unwrap_or(0);
    format!("{sign}{whole}.{frac:0>width$}")
}

pub(super) fn exact_numeric_summary(
    mut values: Vec<i128>,
    scale: u32,
) -> Option<(String, String, String, String)> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let min = format_dec(*values.first()?, scale);
    let max = format_dec(*values.last()?, scale);
    let n = values.len();
    let mid = n.checked_div(2)?;
    let median = if n.checked_rem(2) == Some(1) {
        format_dec(*values.get(mid)?, scale)
    } else {
        let left = *values.get(mid.checked_sub(1)?)?;
        let right = *values.get(mid)?;
        let sum = left.checked_add(right)?;
        if sum.checked_rem(2) == Some(0) {
            format_dec(sum.checked_div(2)?, scale)
        } else {
            format_dec(sum.checked_mul(5)?, scale.checked_add(1)?)
        }
    };
    let p95_idx = n
        .saturating_mul(95)
        .div_ceil(100)
        .saturating_sub(1)
        .min(n.saturating_sub(1));
    let p95 = format_dec(*values.get(p95_idx)?, scale);
    Some((min, max, median, p95))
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

fn validate_civil(year: i128, month: i128, day: i128) -> Option<i128> {
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return None;
    }
    (1..=month_days(year, month)?)
        .contains(&day)
        .then_some(())?;
    days_from_civil(year, month, day)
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
    validate_civil(year, month, day)
}

pub(super) fn date_key(text: &str) -> Option<i128> {
    let bytes = text.as_bytes();
    (bytes.len() == 10).then_some(())?;
    date_prefix(bytes)
}

fn parse_compact_ymd(text: &str) -> Option<i128> {
    let bytes = text.as_bytes();
    (bytes.len() == 8).then_some(())?;
    let (year, month, day) = (
        digits(bytes, 0, 4)?,
        digits(bytes, 4, 2)?,
        digits(bytes, 6, 2)?,
    );
    validate_civil(year, month, day)
}

fn parse_slash_parts(text: &str) -> Option<(&str, &str, &str)> {
    let mut parts = text.split('/');
    let a = parts.next()?;
    let b = parts.next()?;
    let c = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

fn parse_slash_ymd(text: &str) -> Option<i128> {
    let (y, m, d) = parse_slash_parts(text)?;
    if y.len() != 4 || !(1..=2).contains(&m.len()) || !(1..=2).contains(&d.len()) {
        return None;
    }
    let year = digits(y.as_bytes(), 0, y.len())?;
    let month = digits(m.as_bytes(), 0, m.len())?;
    let day = digits(d.as_bytes(), 0, d.len())?;
    validate_civil(year, month, day)
}

fn parse_slash_mdy_or_dmy_parts(text: &str) -> Option<(i128, i128, i128)> {
    let (a, b, y) = parse_slash_parts(text)?;
    if y.len() != 4 || !(1..=2).contains(&a.len()) || !(1..=2).contains(&b.len()) {
        return None;
    }
    let first = digits(a.as_bytes(), 0, a.len())?;
    let second = digits(b.as_bytes(), 0, b.len())?;
    let year = digits(y.as_bytes(), 0, y.len())?;
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return None;
    }
    Some((first, second, year))
}

fn parse_slash_mdy(text: &str) -> Option<i128> {
    let (month, day, year) = parse_slash_mdy_or_dmy_parts(text)?;
    validate_civil(year, month, day)
}

fn parse_slash_dmy(text: &str) -> Option<i128> {
    let (day, month, year) = parse_slash_mdy_or_dmy_parts(text)?;
    validate_civil(year, month, day)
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

pub(super) fn parse_temporal(text: &str, format: DateFormat) -> Option<i128> {
    match format {
        DateFormat::IsoYmd => date_key(text),
        DateFormat::CompactYmd => parse_compact_ymd(text),
        DateFormat::SlashYmd => parse_slash_ymd(text),
        DateFormat::SlashMdy => parse_slash_mdy(text),
        DateFormat::SlashDmy => parse_slash_dmy(text),
        DateFormat::Rfc3339 => instant_key(text),
    }
}

#[derive(Default)]
struct DateTally {
    iso_ymd: usize,
    compact_ymd: usize,
    slash_ymd: usize,
    slash_mdy: usize,
    slash_dmy: usize,
    rfc3339: usize,
    mdy_only: usize,
    dmy_only: usize,
    any_date: usize,
}

impl DateTally {
    fn observe(&mut self, value: &str, allow_compact_ymd: bool) {
        let is_iso = date_key(value).is_some();
        let is_compact = allow_compact_ymd && parse_compact_ymd(value).is_some();
        let is_symd = parse_slash_ymd(value).is_some();
        let is_mdy = parse_slash_mdy(value).is_some();
        let is_dmy = parse_slash_dmy(value).is_some();
        let is_rfc = instant_key(value).is_some();

        self.iso_ymd = self.iso_ymd.saturating_add(usize::from(is_iso));
        self.compact_ymd = self.compact_ymd.saturating_add(usize::from(is_compact));
        self.slash_ymd = self.slash_ymd.saturating_add(usize::from(is_symd));
        self.slash_mdy = self.slash_mdy.saturating_add(usize::from(is_mdy));
        self.slash_dmy = self.slash_dmy.saturating_add(usize::from(is_dmy));
        self.rfc3339 = self.rfc3339.saturating_add(usize::from(is_rfc));
        self.mdy_only = self.mdy_only.saturating_add(usize::from(is_mdy && !is_dmy));
        self.dmy_only = self.dmy_only.saturating_add(usize::from(is_dmy && !is_mdy));
        let any = is_iso || is_compact || is_symd || is_mdy || is_dmy || is_rfc;
        self.any_date = self.any_date.saturating_add(usize::from(any));
    }

    fn distinct_families(&self) -> usize {
        usize::from(self.iso_ymd > 0)
            .saturating_add(usize::from(self.compact_ymd > 0))
            .saturating_add(usize::from(self.slash_ymd > 0))
            .saturating_add(usize::from(self.slash_mdy > 0 || self.slash_dmy > 0))
            .saturating_add(usize::from(self.rfc3339 > 0))
    }
}

fn meets_date_threshold(matched: usize, total: usize, allow_majority: bool) -> bool {
    matched == total
        || (allow_majority
            && at_least(
                u32::try_from(matched).unwrap_or(u32::MAX),
                u32::try_from(total).unwrap_or(u32::MAX),
                95,
            ))
}

pub(super) fn infer_date_format(
    present: &[&str],
    allow_majority: bool,
    allow_compact_ymd: bool,
) -> DateInference {
    let total = present.len();
    if total == 0 {
        return DateInference::None;
    }
    let mut tally = DateTally::default();
    for &value in present {
        tally.observe(value, allow_compact_ymd);
    }

    let mdy_ok = meets_date_threshold(tally.slash_mdy, total, allow_majority);
    let dmy_ok = meets_date_threshold(tally.slash_dmy, total, allow_majority);
    if (mdy_ok || dmy_ok) && tally.mdy_only > 0 && tally.dmy_only > 0 {
        return DateInference::MixedFormats;
    }
    if mdy_ok && dmy_ok {
        return match tally.slash_mdy.cmp(&tally.slash_dmy) {
            std::cmp::Ordering::Greater => DateInference::Resolved {
                format: DateFormat::SlashMdy,
                is_instant: false,
            },
            std::cmp::Ordering::Less => DateInference::Resolved {
                format: DateFormat::SlashDmy,
                is_instant: false,
            },
            std::cmp::Ordering::Equal => DateInference::AmbiguousSlashOrder,
        };
    }
    if mdy_ok {
        return DateInference::Resolved {
            format: DateFormat::SlashMdy,
            is_instant: false,
        };
    }
    if dmy_ok {
        return DateInference::Resolved {
            format: DateFormat::SlashDmy,
            is_instant: false,
        };
    }
    if meets_date_threshold(tally.iso_ymd, total, allow_majority) {
        return DateInference::Resolved {
            format: DateFormat::IsoYmd,
            is_instant: false,
        };
    }
    if meets_date_threshold(tally.rfc3339, total, allow_majority) {
        return DateInference::Resolved {
            format: DateFormat::Rfc3339,
            is_instant: true,
        };
    }
    if meets_date_threshold(tally.slash_ymd, total, allow_majority) {
        return DateInference::Resolved {
            format: DateFormat::SlashYmd,
            is_instant: false,
        };
    }
    if allow_compact_ymd && meets_date_threshold(tally.compact_ymd, total, allow_majority) {
        return DateInference::Resolved {
            format: DateFormat::CompactYmd,
            is_instant: false,
        };
    }

    let conflicting_slash = tally.mdy_only > 0 && tally.dmy_only > 0;
    if tally.any_date > 0
        && at_least(
            u32::try_from(tally.any_date).unwrap_or(u32::MAX),
            u32::try_from(total).unwrap_or(u32::MAX),
            80,
        )
        && (tally.distinct_families() >= 2 || conflicting_slash)
    {
        return DateInference::MixedFormats;
    }

    DateInference::None
}

pub(super) fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn is_crockford_base32(byte: u8) -> bool {
    let upper = byte.to_ascii_uppercase();
    upper.is_ascii_digit()
        || (upper.is_ascii_uppercase() && !matches!(upper, b'I' | b'L' | b'O' | b'U'))
}

pub(super) fn is_ulid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 26
        && bytes
            .first()
            .is_some_and(|first| (b'0'..=b'7').contains(first))
        && bytes.iter().all(|byte| is_crockford_base32(*byte))
}

const CURRENCY_PREFIXES: [(&str, &str); 5] =
    [("$", "$"), ("€", "€"), ("£", "£"), ("¥", "¥"), ("₹", "₹")];

const CURRENCY_CODES: [&str; 10] = [
    "USD", "EUR", "GBP", "JPY", "CAD", "AUD", "CHF", "EGP", "SAR", "AED",
];

fn strip_grouped_commas(text: &str) -> Option<String> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, fraction) = match body.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (body, None),
    };
    let clean_whole = if whole.contains(',') {
        let mut groups = whole.split(',');
        let first = groups.next()?;
        if first.is_empty() || first.len() > 3 || !first.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut out = String::from(first);
        let mut count = 0_usize;
        for group in groups {
            if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            out.push_str(group);
            count = count.saturating_add(1);
        }
        if count == 0 {
            return None;
        }
        out
    } else {
        whole.to_owned()
    };
    let mut assembled = String::new();
    if negative {
        assembled.push('-');
    }
    assembled.push_str(&clean_whole);
    if let Some(frac) = fraction {
        assembled.push('.');
        assembled.push_str(frac);
    }
    Some(assembled)
}

pub(super) fn parse_currency_amount(text: &str) -> Option<(&'static str, Dec)> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (leading_neg, rest) = match trimmed.strip_prefix('-') {
        Some(body) => (true, body.trim_start()),
        None => (false, trimmed),
    };
    let mut matched: Option<(&'static str, &str)> = None;
    for (prefix, tag) in CURRENCY_PREFIXES {
        if let Some(after) = rest.strip_prefix(prefix) {
            matched = Some((tag, after.trim_start()));
            break;
        }
    }
    if matched.is_none() {
        for code in CURRENCY_CODES {
            if let Some(after) = rest.strip_prefix(code)
                && let Some(after_space) = after.strip_prefix(' ')
            {
                matched = Some((code, after_space.trim_start()));
                break;
            }
            if let Some(before) = rest.strip_suffix(code)
                && let Some(before_space) = before.strip_suffix(' ')
            {
                matched = Some((code, before_space.trim_end()));
                break;
            }
        }
    }
    let (symbol, raw_number) = matched?;
    let (inner_neg, unsigned) = match raw_number.strip_prefix('-') {
        Some(body) if !leading_neg => (true, body),
        Some(_) => return None,
        None => (false, raw_number),
    };
    let cleaned = strip_grouped_commas(unsigned)?;
    let number = if leading_neg || inner_neg {
        format!("-{cleaned}")
    } else {
        cleaned
    };
    let dec = parse_dec(&number)?;
    Some((symbol, dec))
}

pub(super) fn at_least(part: u32, whole: u32, percent: u64) -> bool {
    u64::from(part).saturating_mul(100) >= u64::from(whole).saturating_mul(percent)
}
