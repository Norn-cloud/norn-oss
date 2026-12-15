use std::cmp::Ordering;

use super::{Outcome, refusal};
use norn_cell::analytics::{Column, ColumnKind, Grain, PointLaw, Value};

pub(super) const STORAGE_DIGITS: u32 = 38;
const MAX_STORAGE_SCALE: u32 = 37;
const EXACT_MANTISSA: u128 = 79_228_162_514_264_337_593_543_950_335;
const MAX_COEFFICIENT: u128 = 9_000_000_000_000_000_000;
const DAY: i64 = 86_400;

fn pow10(n: u32) -> Option<i128> {
    10_i128.checked_pow(n)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Dec {
    pub m: i128,
    pub s: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DecError {
    Shape,
    Scale,
    Range,
}

impl Dec {
    pub(super) fn parse_at(text: &str, scale: u32) -> Result<Self, DecError> {
        let (neg, body) = match text.as_bytes().first() {
            Some(b'-') => (true, text.get(1..).unwrap_or_default()),
            Some(b'+') => (false, text.get(1..).unwrap_or_default()),
            Some(_) | None => (false, text),
        };
        let (whole, frac) = body.split_once('.').unwrap_or((body, ""));
        let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        if whole.is_empty()
            || !digits(whole)
            || !digits(frac)
            || (body.contains('.') && frac.is_empty())
        {
            return Err(DecError::Shape);
        }
        if u32::try_from(frac.len()).map_or(true, |len| len > scale) {
            return Err(DecError::Scale);
        }
        let mut mag = 0_i128;
        let pad = frac.len()..usize::try_from(scale).map_err(|_e| DecError::Range)?;
        for b in whole.bytes().chain(frac.bytes()).chain(pad.map(|_| b'0')) {
            mag = mag
                .checked_mul(10)
                .and_then(|v| v.checked_add(i128::from(b.wrapping_sub(b'0'))))
                .ok_or(DecError::Range)?;
        }
        if mag >= pow10(STORAGE_DIGITS).ok_or(DecError::Range)? {
            return Err(DecError::Range);
        }
        Ok(Self {
            m: if neg { mag.saturating_neg() } else { mag },
            s: scale,
        })
    }

    pub(super) fn cast(text: &str, scale: u32) -> Option<Self> {
        let canon = norn_ir::Decimal::parse(text).ok()?.canonical();
        let (neg, body) = canon
            .strip_prefix('-')
            .map_or((false, canon.as_str()), |r| (true, r));
        let (whole, frac) = body.split_once('.').unwrap_or((body, ""));
        let (kept, dropped) = frac.split_at(frac.len().min(usize::try_from(scale).ok()?));
        let digits = if kept.is_empty() {
            whole.to_owned()
        } else {
            format!("{whole}.{kept}")
        };
        let mut val = Self::parse_at(&digits, scale).ok()?;
        if dropped.as_bytes().first().is_some_and(|d| *d >= b'5') {
            val.m = val.m.checked_add(1)?;
        }
        if neg {
            val.m = val.m.saturating_neg();
        }
        (val.m.unsigned_abs() < pow10(STORAGE_DIGITS)?.unsigned_abs()).then_some(val)
    }

    pub(super) fn text(self) -> String {
        use std::fmt::Write as _;
        let scale = usize::try_from(self.s).unwrap_or(0);
        let mag = self.m.unsigned_abs();
        let neg = self.m < 0;
        if scale == 0 {
            let mut out = String::with_capacity(40);
            if neg {
                out.push('-');
            }
            let _written = write!(out, "{mag}");
            return out;
        }
        let mut digits = String::with_capacity(40);
        let _written = write!(digits, "{mag}");
        let mut out =
            String::with_capacity(digits.len().max(scale.saturating_add(1)).saturating_add(2));
        if neg {
            out.push('-');
        }
        if digits.len() <= scale {
            out.push_str("0.");
            for _ in 0..scale.saturating_sub(digits.len()) {
                out.push('0');
            }
            out.push_str(&digits);
        } else {
            let split = digits.len().saturating_sub(scale);
            if let (Some(w), Some(f)) = (digits.get(..split), digits.get(split..)) {
                out.push_str(w);
                out.push('.');
                out.push_str(f);
            }
        }
        out
    }

    pub(super) fn canonical(self) -> String {
        let t = self.text();
        let trimmed = if t.contains('.') {
            t.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            t
        };
        if trimmed == "-0" {
            "0".to_owned()
        } else {
            trimmed
        }
    }

    pub(super) fn rescale(self, scale: u32) -> Option<Self> {
        match scale.cmp(&self.s) {
            Ordering::Equal => Some(self),
            Ordering::Greater => Some(Self {
                m: self.m.checked_mul(pow10(scale.checked_sub(self.s)?)?)?,
                s: scale,
            }),
            Ordering::Less => {
                let f = pow10(self.s.checked_sub(scale)?)?;
                (self.m.checked_rem(f)? == 0).then(|| Self {
                    m: self.m.checked_div(f).unwrap_or(0),
                    s: scale,
                })
            }
        }
    }

    pub(super) fn compare(self, other: Self) -> Ordering {
        let split = |d: Self| {
            let f = pow10(d.s).unwrap_or(1);
            (d.m.div_euclid(f), d.m.rem_euclid(f), d.s)
        };
        let ((aw, af, as_), (bw, bf, bs)) = (split(self), split(other));
        aw.cmp(&bw).then_with(|| {
            let sc = as_.max(bs);
            let lift = |f: i128, s: u32| {
                f.checked_mul(pow10(sc.saturating_sub(s)).unwrap_or(1))
                    .unwrap_or(i128::MAX)
            };
            lift(af, as_).cmp(&lift(bf, bs))
        })
    }

    pub(super) const fn in_bulk_range(self) -> bool {
        self.m.unsigned_abs() <= EXACT_MANTISSA
    }

    pub(super) fn checked_add(self, other: Self) -> Option<Self> {
        let s = self.s.max(other.s);
        let (a, b) = (self.rescale(s)?, other.rescale(s)?);
        Some(Self {
            m: a.m.checked_add(b.m)?,
            s,
        })
        .filter(|d| pow10(STORAGE_DIGITS).is_some_and(|l| d.m.unsigned_abs() < l.unsigned_abs()))
    }

    pub(super) fn checked_mul(self, other: Self) -> Option<Self> {
        Some(Self {
            m: self.m.checked_mul(other.m)?,
            s: self.s.checked_add(other.s)?,
        })
        .filter(|d| {
            d.s <= MAX_STORAGE_SCALE
                && pow10(STORAGE_DIGITS).is_some_and(|l| d.m.unsigned_abs() < l.unsigned_abs())
        })
    }

    pub(super) fn millionths(self) -> Option<i64> {
        let six = self.rescale(6)?;
        (six.m.unsigned_abs() <= MAX_COEFFICIENT)
            .then(|| i64::try_from(six.m).ok())
            .flatten()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Cell {
    Null,
    Text(String),
    Bool(bool),
    Dec(Dec),
    Instant { text: String, t: i64, n: i32 },
}

impl Cell {
    pub(super) const fn is_present(&self) -> bool {
        !matches!(self, Self::Null)
    }

    pub(super) fn of_value(kind: ColumnKind, value: &Value) -> Result<Self, String> {
        let text = match value {
            Value::Null => return Ok(Self::Null),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(t) | Value::Text(t) | Value::Json(t) | Value::Instant { text: t, .. } => {
                t.clone()
            }
        };
        let num = |s: u32| {
            Dec::cast(&text, s)
                .map(Self::Dec)
                .ok_or_else(|| format!("{text:?} is not a decimal of scale {s}"))
        };
        Ok(match (kind, value) {
            (ColumnKind::Integer, _) => num(0)?,
            (ColumnKind::Decimal { scale }, _) => num(scale)?,
            (ColumnKind::Boolean, Value::Bool(b)) => Self::Bool(*b),
            (ColumnKind::Boolean, _) => Self::Bool(text.eq_ignore_ascii_case("true")),
            (_, Value::Instant { secs, nanos, .. }) => Self::Instant {
                text,
                t: *secs,
                n: i32::try_from(*nanos).unwrap_or(i32::MAX),
            },
            (
                ColumnKind::Text | ColumnKind::Timestamp | ColumnKind::Date | ColumnKind::Opaque,
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::Text(_) | Value::Json(_),
            ) => Self::Text(text),
        })
    }

    pub(super) fn text(&self) -> Option<String> {
        match self {
            Self::Null => None,
            Self::Text(t) | Self::Instant { text: t, .. } => Some(t.clone()),
            Self::Bool(b) => Some(b.to_string()),
            Self::Dec(d) => Some(d.text()),
        }
    }

    pub(super) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(t) | Self::Instant { text: t, .. } => Some(t),
            Self::Null | Self::Bool(_) | Self::Dec(_) => None,
        }
    }

    pub(super) const fn instant(&self) -> Option<(i64, i32)> {
        match self {
            Self::Instant { t, n, .. } => Some((*t, *n)),
            Self::Null | Self::Text(_) | Self::Bool(_) | Self::Dec(_) => None,
        }
    }

    pub(super) fn present(&self, kind: ColumnKind) -> Option<Value> {
        Some(match (kind, self) {
            (_, Self::Null) => return None,
            (ColumnKind::Integer | ColumnKind::Decimal { .. }, Self::Dec(d)) => {
                Value::Number(d.canonical())
            }
            (ColumnKind::Integer | ColumnKind::Decimal { .. }, _) => {
                let text = self.text()?;
                Value::Number(norn_ir::Decimal::parse(&text).map_or(text, |d| d.canonical()))
            }
            (ColumnKind::Timestamp | ColumnKind::Date, Self::Instant { text, t, n }) => {
                Value::Instant {
                    text: text.clone(),
                    secs: *t,
                    nanos: u32::try_from(*n).ok()?,
                }
            }
            (ColumnKind::Timestamp | ColumnKind::Date, _) => return None,
            (ColumnKind::Boolean, Self::Bool(b)) => Value::Bool(*b),
            (ColumnKind::Boolean, _) => Value::Bool(self.text()?.as_str() == "true"),
            (ColumnKind::Text, Self::Text(t)) => Value::Text(t.clone()),
            (ColumnKind::Text, _) => Value::Text(self.text()?),
            (ColumnKind::Opaque, Self::Text(t)) => Value::Json(t.clone()),
            (ColumnKind::Opaque, _) => Value::Json(self.text()?),
        })
    }

    pub(super) fn order(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Dec(a), Self::Dec(b)) => a.compare(*b),
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::Instant { t, n, .. }, Self::Instant { t: u, n: m, .. }) => (t, n).cmp(&(u, m)),
            (Self::Text(a), Self::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Self::Null, Self::Null) => Ordering::Equal,
            (Self::Null, _) => Ordering::Less,
            (_, Self::Null) => Ordering::Greater,
            (a, b) => a.text().cmp(&b.text()),
        }
    }
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    norn_ir::calendar::days_from_civil(y, m, d).unwrap_or(if y < 0 { i64::MIN } else { i64::MAX })
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    norn_ir::calendar::civil_from_days(days).unwrap_or((
        if days < 0 { i64::MIN } else { i64::MAX },
        1,
        1,
    ))
}

pub(super) fn period_start(t: i64, grain: Grain) -> i64 {
    let day = t.div_euclid(DAY);
    let (year, month, _) = civil_from_days(day);
    match grain {
        Grain::Day => day,
        Grain::Week => day.saturating_sub(day.saturating_add(3).rem_euclid(7)),
        Grain::Month => days_from_civil(year, month, 1),
        Grain::Quarter => days_from_civil(
            year,
            month
                .saturating_sub(1)
                .div_euclid(3)
                .saturating_mul(3)
                .saturating_add(1),
            1,
        ),
        Grain::Year => days_from_civil(year, 1, 1),
    }
}

fn parse_date(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 10
        || !b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
    {
        return None;
    }
    let date: jiff::civil::Date = text.parse().ok()?;
    let ts = jiff::tz::Offset::UTC
        .to_timestamp(date.at(0, 0, 0, 0))
        .ok()?;
    Some(ts.as_second())
}

fn parse_timestamp(text: &str) -> Option<(i64, i32)> {
    let b = text.as_bytes();
    let len = b.len();
    if !(20..=35).contains(&len)
        || !text.is_ascii()
        || !b.get(..19)?.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T',
            13 | 16 => *c == b':',
            _ => c.is_ascii_digit(),
        })
        || b.get(17..19) == Some(&b"60"[..])
    {
        return None;
    }
    let zone_start = if text.ends_with('Z') {
        len.checked_sub(1)?
    } else {
        let z_start = len.checked_sub(6)?;
        let z = b.get(z_start..)?;
        if !matches!(z.first(), Some(b'+' | b'-'))
            || z.get(3) != Some(&b':')
            || z == &b"-00:00"[..]
            || !z.get(1..3)?.iter().all(u8::is_ascii_digit)
            || !z.get(4..6)?.iter().all(u8::is_ascii_digit)
        {
            return None;
        }
        let zh = text
            .get(z_start.checked_add(1)?..z_start.checked_add(3)?)?
            .parse::<u8>()
            .ok()?;
        let zm = text
            .get(z_start.checked_add(4)?..z_start.checked_add(6)?)?
            .parse::<u8>()
            .ok()?;
        if zh > 23 || zm > 59 {
            return None;
        }
        z_start
    };
    if zone_start > 19 {
        let frac = b.get(19..zone_start)?;
        if frac.first() != Some(&b'.')
            || !(2..=10).contains(&frac.len())
            || !frac.get(1..)?.iter().all(u8::is_ascii_digit)
        {
            return None;
        }
    }
    let ts: jiff::Timestamp = text.parse().ok()?;
    let utc = ts.as_second();
    (-62_167_219_200..=253_402_300_799)
        .contains(&utc)
        .then_some((utc, ts.subsec_nanosecond()))
}

pub(super) fn format_second(secs: i64) -> String {
    let (y, m, d) = civil_from_days(secs.div_euclid(DAY));
    let w = secs.rem_euclid(DAY);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        w.div_euclid(3600),
        w.rem_euclid(3600).div_euclid(60),
        w.rem_euclid(60)
    )
}

pub(super) fn format_day(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

pub(super) fn check_laws(column: &Column) -> Outcome<()> {
    for law in &column.laws {
        match law {
            PointLaw::Min(bound) | PointLaw::Max(bound) => {
                if norn_ir::Decimal::parse(bound)
                    .ok()
                    .as_ref()
                    .is_none_or(|d| d.canonical() != *bound)
                {
                    return Err(refusal(
                        "bulk.unsupported_law",
                        "a bound that is not a canonical decimal",
                    ));
                }
            }
            PointLaw::Unchecked => {
                return Err(refusal(
                    "bulk.unsupported_law",
                    format!("{} declares an unchecked constraint", column.id),
                ));
            }
            PointLaw::OneOf(_) | PointLaw::MinLength(_) | PointLaw::MaxLength(_) => {}
        }
    }
    Ok(())
}

pub(super) fn type_text(column: &Column, text: Option<&str>) -> Result<Cell, String> {
    let Some(text) = text else {
        return if column.nullable {
            Ok(Cell::Null)
        } else {
            Err("bulk.required".to_owned())
        };
    };
    let cell = match column.kind {
        ColumnKind::Text | ColumnKind::Opaque => Cell::Text(text.to_owned()),
        ColumnKind::Integer => {
            let v = Dec::parse_at(text, 0).map_err(|_e| "bulk.not_integer".to_owned())?;
            i64::try_from(v.m).map_or_else(
                |_e| Err("bulk.out_of_range".to_owned()),
                |_| Ok(Cell::Dec(v)),
            )?
        }
        ColumnKind::Decimal { scale } => {
            let v = match Dec::parse_at(text, scale) {
                Ok(v) => v,
                Err(DecError::Scale) => return Err("bulk.scale_exceeded".to_owned()),
                Err(DecError::Shape | DecError::Range) => return Err("bulk.not_decimal".to_owned()),
            };
            let (mut mag, mut sc) = (v.m.unsigned_abs(), v.s);
            while mag > 0 && sc > 0 && mag.rem_euclid(10) == 0 {
                mag = mag.div_euclid(10);
                sc = sc.saturating_sub(1);
            }
            if sc > 28 || mag > EXACT_MANTISSA {
                return Err("bulk.out_of_range".to_owned());
            }
            Cell::Dec(v)
        }
        ColumnKind::Boolean if text.eq_ignore_ascii_case("true") => Cell::Bool(true),
        ColumnKind::Boolean if text.eq_ignore_ascii_case("false") => Cell::Bool(false),
        ColumnKind::Boolean => return Err("bulk.not_boolean".to_owned()),
        ColumnKind::Date => parse_date(text)
            .map(|t| Cell::Instant {
                text: text.to_owned(),
                t,
                n: 0,
            })
            .ok_or_else(|| "bulk.not_date".to_owned())?,
        ColumnKind::Timestamp => parse_timestamp(text)
            .map(|(t, n)| Cell::Instant {
                text: text.to_owned(),
                t,
                n,
            })
            .ok_or_else(|| "bulk.not_timestamp".to_owned())?,
    };
    first_law(column, &cell).map_or(Ok(cell), |reason| Err(reason.to_owned()))
}

fn cell_text_cow(cell: &Cell) -> Option<std::borrow::Cow<'_, str>> {
    if let Some(s) = cell.as_str() {
        Some(std::borrow::Cow::Borrowed(s))
    } else {
        cell.text().map(std::borrow::Cow::Owned)
    }
}

fn first_law(column: &Column, cell: &Cell) -> Option<&'static str> {
    if matches!(cell, Cell::Null) || column.laws.is_empty() {
        return None;
    }
    column.laws.iter().find_map(|law| match law {
        PointLaw::OneOf(vals) => {
            let ok = match cell {
                Cell::Dec(v) => {
                    let canon = v.canonical();
                    vals.iter().any(|s| {
                        s == &canon
                            || norn_ir::Decimal::parse(s).is_ok_and(|d| d.canonical() == canon)
                    })
                }
                Cell::Null | Cell::Text(_) | Cell::Bool(_) | Cell::Instant { .. } => {
                    let text = cell_text_cow(cell)?;
                    vals.iter().any(|s| s == text.as_ref())
                }
            };
            (!ok).then_some("bulk.not_in_enum")
        }
        PointLaw::Min(b) | PointLaw::Max(b) => {
            let sc =
                |s: &str| u32::try_from(s.split_once('.').map_or(0, |(_, f)| f.len())).unwrap_or(0);
            let target = Dec::parse_at(b, sc(b)).ok()?;
            let val = match cell {
                Cell::Dec(d) => *d,
                Cell::Null | Cell::Text(_) | Cell::Bool(_) | Cell::Instant { .. } => {
                    let text = cell_text_cow(cell)?;
                    Dec::parse_at(text.as_ref(), sc(text.as_ref())).ok()?
                }
            };
            if matches!(law, PointLaw::Min(_)) {
                val.compare(target).is_lt().then_some("bulk.below_min")
            } else {
                val.compare(target).is_gt().then_some("bulk.above_max")
            }
        }
        PointLaw::MinLength(n) => {
            let text = cell_text_cow(cell)?;
            (u64::try_from(text.chars().count()).unwrap_or(u64::MAX) < *n)
                .then_some("bulk.too_short")
        }
        PointLaw::MaxLength(n) => {
            let text = cell_text_cow(cell)?;
            (u64::try_from(text.chars().count()).unwrap_or(u64::MAX) > *n)
                .then_some("bulk.too_long")
        }
        PointLaw::Unchecked => None,
    })
}
