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
        let (digits, sign) = (
            self.m.unsigned_abs().to_string(),
            if self.m < 0 { "-" } else { "" },
        );
        let scale = usize::try_from(self.s).unwrap_or(0);
        if scale == 0 {
            return format!("{sign}{digits}");
        }
        let padded = format!("{digits:0>width$}", width = scale.saturating_add(1));
        let (w, f) = padded
            .split_at_checked(padded.len().saturating_sub(scale))
            .unwrap_or((&padded, ""));
        format!("{sign}{w}.{f}")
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
        let text = self.text()?;
        Some(match kind {
            ColumnKind::Integer | ColumnKind::Decimal { .. } => {
                Value::Number(norn_ir::Decimal::parse(&text).map_or(text, |d| d.canonical()))
            }
            ColumnKind::Timestamp | ColumnKind::Date => {
                let (secs, nanos) = self.instant()?;
                Value::Instant {
                    text,
                    secs,
                    nanos: u32::try_from(nanos).ok()?,
                }
            }
            ColumnKind::Boolean => Value::Bool(text == "true"),
            ColumnKind::Text => Value::Text(text),
            ColumnKind::Opaque => Value::Json(text),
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

fn valid_date(y: i64, m: u32, d: u32) -> bool {
    (1..=12).contains(&m) && d >= 1 && civil_from_days(days_from_civil(y, m, d)) == (y, m, d)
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

fn two(text: &str, at: usize) -> Option<u32> {
    let part = text.get(at..at.checked_add(2)?)?;
    part.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| part.parse().ok())?
}

fn parse_date(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 10
        || b.get(4) != Some(&b'-')
        || b.get(7) != Some(&b'-')
        || !b
            .iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return None;
    }
    let (y, m, d) = (
        text.get(..4)?.parse::<i64>().ok()?,
        two(text, 5)?,
        two(text, 8)?,
    );
    valid_date(y, m, d).then(|| days_from_civil(y, m, d).saturating_mul(DAY))
}

fn parse_timestamp(text: &str) -> Option<(i64, i32)> {
    let len = text.len();
    if !(20..=35).contains(&len) || !text.is_ascii() {
        return None;
    }
    let (zone, offset) = if text.ends_with('Z') {
        ("Z", 0_i64)
    } else {
        let z = text.get(len.checked_sub(6)?..)?;
        let zb = z.as_bytes();
        let (zh, zm) = (two(z, 1)?, two(z, 4)?);
        if !(matches!(zb.first(), Some(b'+' | b'-'))
            && zb.get(3) == Some(&b':')
            && zh <= 23
            && zm <= 59
            && z != "-00:00")
        {
            return None;
        }
        let span = i64::from(zh)
            .saturating_mul(3600)
            .saturating_add(i64::from(zm).saturating_mul(60));
        (
            z,
            if z.starts_with('-') {
                span.saturating_neg()
            } else {
                span
            },
        )
    };
    let head = text.get(..19)?;
    let shaped = head.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        10 => b == b'T',
        13 | 16 => b == b':',
        _ => b.is_ascii_digit(),
    });
    let (hour, min, sec) = (two(head, 11)?, two(head, 14)?, two(head, 17)?);
    let (year, month, day) = (
        head.get(..4)?.parse::<i64>().ok()?,
        two(head, 5)?,
        two(head, 8)?,
    );
    if !shaped || hour > 23 || min > 59 || sec > 59 || !valid_date(year, month, day) {
        return None;
    }
    let frac = text.get(19..len.checked_sub(zone.len())?)?;
    let nanos = if frac.is_empty() {
        0
    } else {
        let d = frac.strip_prefix('.')?;
        if d.is_empty() || d.len() > 9 || !d.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        format!("{d:0<9}").parse::<i32>().ok()?
    };
    let utc = days_from_civil(year, month, day)
        .saturating_mul(DAY)
        .saturating_add(i64::from(hour).saturating_mul(3600))
        .saturating_add(i64::from(min).saturating_mul(60))
        .saturating_add(i64::from(sec))
        .saturating_sub(offset);
    (-62_167_219_200..=253_402_300_799)
        .contains(&utc)
        .then_some((utc, nanos))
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

fn first_law(column: &Column, cell: &Cell) -> Option<&'static str> {
    let text = cell.text()?;
    column.laws.iter().find_map(|law| match law {
        PointLaw::OneOf(vals) => {
            let ok = match cell {
                Cell::Dec(v) => vals.iter().any(|s| {
                    norn_ir::Decimal::parse(s).is_ok_and(|d| d.canonical() == v.canonical())
                }),
                Cell::Null | Cell::Text(_) | Cell::Bool(_) | Cell::Instant { .. } => {
                    vals.contains(&text)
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
                    Dec::parse_at(&text, sc(&text)).ok()?
                }
            };
            if matches!(law, PointLaw::Min(_)) {
                val.compare(target).is_lt().then_some("bulk.below_min")
            } else {
                val.compare(target).is_gt().then_some("bulk.above_max")
            }
        }
        PointLaw::MinLength(n) => (u64::try_from(text.chars().count()).unwrap_or(u64::MAX) < *n)
            .then_some("bulk.too_short"),
        PointLaw::MaxLength(n) => (u64::try_from(text.chars().count()).unwrap_or(u64::MAX) > *n)
            .then_some("bulk.too_long"),
        PointLaw::Unchecked => None,
    })
}
