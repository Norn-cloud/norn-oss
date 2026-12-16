#![doc = " Runtime values: exact decimals, civil dates and the closed value tree."]

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

use norn_ir::v2::core::{DateOverflowMode, TrapKind};

use crate::num::{self, MAX_MANTISSA, MAX_SCALE, Num};

#[doc = " An exact decimal: a mantissa of at most 96 bits at a scale of at most 28."]
#[doc = ""]
#[doc = " Packed into 16 bytes (`[u32; 4]`, align 4): 96-bit unsigned magnitude in"]
#[doc = " `words[0..3]` (little-endian), sign in bit 31 of `words[3]`, and scale"]
#[doc = " (`0..=28`) in bits `0..8` of `words[3]`. Zero always has sign bit `0`, so"]
#[doc = " derived `PartialEq`/`Eq`/`Hash` match exact `(mantissa, scale)` identity."]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Dec {
    words: [u32; 4],
}

const _: () = assert!(std::mem::size_of::<Dec>() == 16);
const _: () = assert!(std::mem::align_of::<Dec>() == 4);

impl fmt::Debug for Dec {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Dec")
            .field("mantissa", &self.mantissa())
            .field("scale", &self.scale())
            .finish()
    }
}

impl Dec {
    #[doc = " The decimal `mantissa / 10^scale`, if it is within the 96-bit bound."]
    #[must_use]
    pub fn new(mantissa: i128, scale: u8) -> Option<Self> {
        if !((-MAX_MANTISSA..=MAX_MANTISSA).contains(&mantissa) && scale <= MAX_SCALE) {
            return None;
        }
        let negative = mantissa < 0;
        let mag = mantissa.unsigned_abs();
        let [b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, _, _, _, _] = mag.to_le_bytes();
        let lo = u32::from_le_bytes([b0, b1, b2, b3]);
        let mid = u32::from_le_bytes([b4, b5, b6, b7]);
        let hi = u32::from_le_bytes([b8, b9, b10, b11]);
        let sign_byte = if negative { 0x80_u8 } else { 0_u8 };
        let flags = u32::from_le_bytes([scale, 0, 0, sign_byte]);
        Some(Self {
            words: [lo, mid, hi, flags],
        })
    }

    #[doc = " Parse canonical decimal text, keeping its fraction digits as the scale."]
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let frac = text.split_once('.').map_or(0, |(_, frac)| frac.len());
        let scale = u8::try_from(frac).ok()?;
        Self::new(num::parse_at(text, scale)?, scale)
    }

    #[doc = " The mantissa."]
    #[inline]
    #[must_use]
    pub const fn mantissa(self) -> i128 {
        let [lo, mid, hi, flags] = self.words;
        let [b0, b1, b2, b3] = lo.to_le_bytes();
        let [b4, b5, b6, b7] = mid.to_le_bytes();
        let [b8, b9, b10, b11] = hi.to_le_bytes();
        let mag =
            i128::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, 0, 0, 0, 0]);
        if (flags & 0x8000_0000) != 0 {
            mag.wrapping_neg()
        } else {
            mag
        }
    }

    #[doc = " The fraction-digit count."]
    #[inline]
    #[must_use]
    pub const fn scale(self) -> u8 {
        let [_, _, _, flags] = self.words;
        let [scale, _, _, _] = flags.to_le_bytes();
        scale
    }

    #[inline]
    pub(crate) const fn num(self) -> Num {
        Num {
            m: self.mantissa(),
            s: self.scale(),
        }
    }
}

impl fmt::Display for Dec {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = [0_u8; 48];
        formatter.write_str(num::format_dec_to_buf(
            self.mantissa(),
            self.scale(),
            &mut buf,
        ))
    }
}

#[doc = " A proleptic Gregorian calendar date in years `1..=9999`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

#[doc = " The first representable date."]
pub(crate) const DATE_MIN: Date = Date {
    year: 1,
    month: 1,
    day: 1,
};

#[doc = " The last representable date."]
pub(crate) const DATE_MAX: Date = Date {
    year: 9999,
    month: 12,
    day: 31,
};

fn leap(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

pub(crate) fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Date {
    #[doc = " The date, if it exists."]
    #[must_use]
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        ((1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days_in_month(year, month)).contains(&day))
        .then_some(Self { year, month, day })
    }

    #[doc = " Parse an ISO 8601 calendar date `YYYY-MM-DD`."]
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('-');
        let field = |part: Option<&str>, width: usize| {
            part.filter(|digits| {
                digits.len() == width && digits.bytes().all(|b| b.is_ascii_digit())
            })
            .and_then(|digits| digits.parse::<u16>().ok())
        };
        let year = field(parts.next(), 4)?;
        let month = u8::try_from(field(parts.next(), 2)?).ok()?;
        let day = u8::try_from(field(parts.next(), 2)?).ok()?;
        if parts.next().is_some() {
            return None;
        }
        Self::new(year, month, day)
    }

    #[doc = " The calendar year."]
    #[must_use]
    pub const fn year(self) -> u16 {
        self.year
    }

    #[doc = " The month of the year, `1..=12`."]
    #[must_use]
    pub const fn month(self) -> u8 {
        self.month
    }

    #[doc = " The day of the month."]
    #[must_use]
    pub const fn day(self) -> u8 {
        self.day
    }

    #[doc = " Whether `self` and `other` fall in one calendar month."]
    pub(crate) fn same_month(self, other: Self) -> bool {
        self.year == other.year && self.month == other.month
    }

    fn month_index(self) -> i64 {
        i64::from(self.year)
            .saturating_mul(12)
            .saturating_add(i64::from(self.month))
            .saturating_sub(1)
    }
}

impl fmt::Display for Date {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:04}-{:02}-{:02}",
            self.year, self.month, self.day
        )
    }
}

#[doc = " `date` plus `months` calendar months. A day past the target month's end is"]
#[doc = " clamped to its last day under [`DateOverflowMode::Clamp`] and traps under"]
#[doc = " [`DateOverflowMode::Reject`]; a year outside `1..=9999` always traps."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`TrapKind::DateOverflow`]."]
pub fn add_months(date: Date, months: i64, mode: DateOverflowMode) -> Result<Date, TrapKind> {
    let index = date
        .month_index()
        .checked_add(months)
        .ok_or(TrapKind::DateOverflow)?;
    let year = index
        .checked_div_euclid(12)
        .and_then(|year| u16::try_from(year).ok())
        .ok_or(TrapKind::DateOverflow)?;
    let month = index
        .checked_rem_euclid(12)
        .and_then(|month| u8::try_from(month).ok())
        .and_then(|month| month.checked_add(1))
        .ok_or(TrapKind::DateOverflow)?;
    if !(1..=9999).contains(&year) {
        return Err(TrapKind::DateOverflow);
    }
    let last = days_in_month(year, month);
    let day = match (date.day > last, mode) {
        (false, _) => date.day,
        (true, DateOverflowMode::Clamp) => last,
        (true, DateOverflowMode::Reject) => return Err(TrapKind::DateOverflow),
    };
    Date::new(year, month, day).ok_or(TrapKind::DateOverflow)
}

#[doc = " A runtime value. `Enum` and `Currency` values are [`Value::Text`]."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Dec(Dec),
    Text(String),
    Date(Date),
    #[doc = " Nanoseconds since the Unix epoch."]
    Instant(i128),
    #[doc = " Elapsed nanoseconds."]
    Duration(i128),
    None,
    Some(Box<Value>),
    List(Vec<Value>),
    Record(BTreeMap<String, Value>),
    #[doc = " Canonical JSON text the checker does not interpret."]
    Json(String),
}

const _: () = assert!(std::mem::size_of::<Value>() <= 32);

impl Value {
    #[doc = " Turn a decoded row field into an entry for the Core read map."]
    #[doc = " Optional reads are wrapped by the evaluator. A nullable field stored as"]
    #[doc = " null has no entry, so use this only where presence probes are forbidden."]
    #[must_use]
    pub fn into_snapshot_read(self) -> Option<Self> {
        match self {
            Self::None => None,
            Self::Some(value) => Some(*value),
            Self::Bool(_)
            | Self::Int(_)
            | Self::Dec(_)
            | Self::Text(_)
            | Self::Date(_)
            | Self::Instant(_)
            | Self::Duration(_)
            | Self::List(_)
            | Self::Record(_)
            | Self::Json(_) => Some(self),
        }
    }

    pub(crate) fn num(&self) -> Option<Num> {
        match self {
            Self::Int(n) => Some(Num {
                m: i128::from(*n),
                s: 0,
            }),
            Self::Dec(dec) => Some(dec.num()),
            Self::Bool(_)
            | Self::Text(_)
            | Self::Date(_)
            | Self::Instant(_)
            | Self::Duration(_)
            | Self::None
            | Self::Some(_)
            | Self::List(_)
            | Self::Record(_)
            | Self::Json(_) => None,
        }
    }

    #[doc = " The exact order of two values of one shape; `None` across shapes."]
    #[must_use]
    pub fn compare(&self, other: &Self) -> Option<Ordering> {
        if let (Self::Int(a), Self::Int(b)) = (self, other) {
            return Some(a.cmp(b));
        }
        if let (Some(a), Some(b)) = (self.num(), other.num()) {
            return num::compare(a, b);
        }
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => Some(a.cmp(b)),
            (Self::Text(a), Self::Text(b)) | (Self::Json(a), Self::Json(b)) => Some(a.cmp(b)),
            (Self::Date(a), Self::Date(b)) => Some(a.cmp(b)),
            (Self::Instant(a), Self::Instant(b)) | (Self::Duration(a), Self::Duration(b)) => {
                Some(a.cmp(b))
            }
            (Self::None, Self::None) => Some(Ordering::Equal),
            (Self::None, Self::Some(_)) => Some(Ordering::Less),
            (Self::Some(_), Self::None) => Some(Ordering::Greater),
            (Self::Some(a), Self::Some(b)) => a.compare(b),
            (Self::List(a), Self::List(b)) => {
                for (left, right) in a.iter().zip(b) {
                    match left.compare(right)? {
                        Ordering::Equal => {}
                        order @ (Ordering::Less | Ordering::Greater) => return Some(order),
                    }
                }
                Some(a.len().cmp(&b.len()))
            }
            (Self::Record(a), Self::Record(b)) => {
                if !a.keys().eq(b.keys()) {
                    return None;
                }
                for (left, right) in a.values().zip(b.values()) {
                    match left.compare(right)? {
                        Ordering::Equal => {}
                        order @ (Ordering::Less | Ordering::Greater) => return Some(order),
                    }
                }
                Some(Ordering::Equal)
            }
            _ => None,
        }
    }
}
