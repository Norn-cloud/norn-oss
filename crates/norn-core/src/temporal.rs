//! Deterministic Ring-0 local timestamp resolution (`ResolveLocalTimestamp`)
//! over proleptic Gregorian years `0001..=9999` and the pinned offline `2025b`
//! IANA timezone database.

use std::fmt;
use std::ops::Range;

use jiff::civil::{Date as JiffDate, DateTime as JiffDateTime, Time as JiffTime};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{Span, Timestamp};
use norn_ir::calendar::days_from_civil;
use norn_ir::v2::core::TrapKind;

use crate::abs::Fault;
use crate::tzdb::{FORBIDDEN_FACTORY_ZONE, PinnedTzdb, TZDB_RELEASE_2025B, TimeZoneResolver};
use crate::value::{Date, Value};

/// Operational default IANA timezone database release (`2025b`) for naming-series
/// allocation and local timestamp resolution provenance.
pub const NAMING_SERIES_TZDB_VERSION: &str = TZDB_RELEASE_2025B;

/// A temporal value did not satisfy the supported wire representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemporalError {
    /// The value is not a real calendar date in `YYYY-MM-DD` form.
    InvalidDate,
    /// The value is not a supported RFC 3339 timestamp with a known offset.
    InvalidTimestamp,
    /// The supplied timezone is absent from the pinned IANA timezone data.
    InvalidTimezone,
    /// The instant does not resolve to a date with a four-digit year.
    InstantOutOfRange,
}

impl fmt::Display for TemporalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDate => f.write_str("expected a real calendar date in YYYY-MM-DD form"),
            Self::InvalidTimestamp => f.write_str(
                "expected an RFC 3339 timestamp with a known explicit offset and at most nanosecond precision",
            ),
            Self::InvalidTimezone => {
                f.write_str("expected a timezone in the pinned IANA timezone database")
            }
            Self::InstantOutOfRange => {
                f.write_str("instant must resolve to a local date with a four-digit year")
            }
        }
    }
}

impl std::error::Error for TemporalError {}

/// A local calendar date used to render naming-series date placeholders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamingSeriesDate {
    /// Four-digit proleptic-Gregorian year.
    pub year: u16,
    /// Month number, from 1 through 12.
    pub month: u8,
    /// Day number in the local month.
    pub day: u8,
}

/// Validates a declared timezone against the operational default IANA tzdb
/// bundle (`2025b`).
///
/// # Errors
///
/// Returns [`TemporalError::InvalidTimezone`] when the timezone is not present.
pub fn validate_timezone(timezone: &str) -> Result<(), TemporalError> {
    lookup_timezone(PinnedTzdb::v2025b(), timezone)
        .map(|_| ())
        .map_err(|_err| TemporalError::InvalidTimezone)
}

/// Converts a supplied Unix epoch-millisecond commit instant to a local date
/// using the operational default IANA tzdb bundle (`2025b`).
///
/// # Errors
///
/// Returns [`TemporalError::InvalidTimezone`] for an unknown IANA timezone, or
/// [`TemporalError::InstantOutOfRange`] if the instant cannot be represented.
pub fn naming_series_date_at(
    epoch_millis: i64,
    timezone: &str,
) -> Result<NamingSeriesDate, TemporalError> {
    let tz = lookup_timezone(PinnedTzdb::v2025b(), timezone)
        .map_err(|_err| TemporalError::InvalidTimezone)?;
    let instant =
        Timestamp::from_second(epoch_millis.div_euclid(1_000)).unwrap_or(if epoch_millis < 0 {
            Timestamp::MIN
        } else {
            Timestamp::MAX
        });
    let offset_millis = i64::from(tz.to_offset(instant).seconds())
        .checked_mul(1_000)
        .ok_or(TemporalError::InstantOutOfRange)?;
    let local_millis = epoch_millis
        .checked_add(offset_millis)
        .ok_or(TemporalError::InstantOutOfRange)?;
    let days = Span::new()
        .try_days(local_millis.div_euclid(86_400_000))
        .map_err(|_err| TemporalError::InstantOutOfRange)?;
    let date = JiffDate::constant(1970, 1, 1)
        .checked_add(days)
        .map_err(|_err| TemporalError::InstantOutOfRange)?;
    let year = date.year();
    if !(0..=9_999).contains(&year) {
        return Err(TemporalError::InstantOutOfRange);
    }
    Ok(NamingSeriesDate {
        year: u16::try_from(year).map_err(|_err| TemporalError::InstantOutOfRange)?,
        month: u8::try_from(date.month()).map_err(|_err| TemporalError::InstantOutOfRange)?,
        day: u8::try_from(date.day()).map_err(|_err| TemporalError::InstantOutOfRange)?,
    })
}

/// Validates the exact `EntityIR` calendar-date representation (`YYYY-MM-DD`).
///
/// # Errors
///
/// Returns [`TemporalError::InvalidDate`] when the spelling or day is invalid.
pub fn validate_date(value: &str) -> Result<(), TemporalError> {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || !value.is_ascii()
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
    {
        return Err(TemporalError::InvalidDate);
    }
    calendar_date(bytes)
        .map(|_| ())
        .ok_or(TemporalError::InvalidDate)
}

/// Parses an RFC 3339 timestamp and returns its canonical UTC instant.
///
/// # Errors
///
/// Returns [`TemporalError::InvalidTimestamp`] when the spelling, calendar
/// value, offset, precision, or normalized UTC year is unsupported.
pub fn canonical_timestamp(value: &str) -> Result<String, TemporalError> {
    let utc = parse_rfc3339_utc(value)?;
    if !(0..=9_999).contains(&utc.year()) {
        return Err(TemporalError::InvalidTimestamp);
    }
    let nanos = utc.subsec_nanosecond();
    let fraction = if nanos == 0 {
        String::new()
    } else if nanos.rem_euclid(1_000_000) == 0 {
        format!(".{:03}", nanos.div_euclid(1_000_000))
    } else if nanos.rem_euclid(1_000) == 0 {
        format!(".{:06}", nanos.div_euclid(1_000))
    } else {
        format!(".{nanos:09}")
    };
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{fraction}Z",
        utc.year(),
        utc.month(),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second()
    ))
}

/// The exact UTC ordering key `(seconds, nanos)` of an admitted RFC 3339 timestamp.
///
/// # Errors
///
/// Returns [`TemporalError::InvalidTimestamp`] for unsupported timestamps.
pub fn timestamp_ordering_key(value: &str) -> Result<(i64, u32), TemporalError> {
    let utc = parse_rfc3339_utc(value)?;
    let since_epoch = utc.duration_since(JiffDateTime::constant(1970, 1, 1, 0, 0, 0, 0));
    let seconds = since_epoch
        .as_secs()
        .checked_sub(i64::from(since_epoch.subsec_nanos() < 0))
        .ok_or(TemporalError::InvalidTimestamp)?;
    let nanos =
        u32::try_from(utc.subsec_nanosecond()).map_err(|_err| TemporalError::InvalidTimestamp)?;
    Ok((seconds, nanos))
}

fn calendar_date(bytes: &[u8]) -> Option<JiffDate> {
    let year = i16::try_from(parse_digits(bytes, 0..4)?).ok()?;
    let month = i8::try_from(parse_digits(bytes, 5..7)?).ok()?;
    let day = i8::try_from(parse_digits(bytes, 8..10)?).ok()?;
    JiffDate::new(year, month, day).ok()
}

fn parse_rfc3339_utc(value: &str) -> Result<JiffDateTime, TemporalError> {
    const INVALID: TemporalError = TemporalError::InvalidTimestamp;
    let bytes = value.as_bytes();
    if !(20..=35).contains(&bytes.len())
        || !value.is_ascii()
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
        || bytes.get(17..19) == Some(&b"60"[..])
    {
        return Err(INVALID);
    }
    let zone_start = if value.ends_with('Z') {
        bytes.len().checked_sub(1).ok_or(INVALID)?
    } else {
        let offset_start = bytes.len().checked_sub(6).ok_or(INVALID)?;
        let offset = bytes.get(offset_start..).ok_or(INVALID)?;
        if !offset.first().is_some_and(|s| matches!(*s, b'+' | b'-'))
            || offset.get(3) != Some(&b':')
            || offset == &b"-00:00"[..]
        {
            return Err(INVALID);
        }
        offset_start
    };
    let field = |range: Range<usize>| parse_digits(bytes, range).ok_or(INVALID);
    let hour = field(11..13)?;
    let minute = field(14..16)?;
    let second = field(17..19)?;
    let nanos = if bytes.get(19) == Some(&b'.') {
        let frac_len = zone_start.checked_sub(20).ok_or(INVALID)?;
        if !(1..=9).contains(&frac_len) {
            return Err(INVALID);
        }
        let exp =
            u32::try_from(9_usize.checked_sub(frac_len).ok_or(INVALID)?).map_err(|_err| INVALID)?;
        let scale = 10_u32.checked_pow(exp).ok_or(INVALID)?;
        field(20..zone_start)?.checked_mul(scale).ok_or(INVALID)?
    } else if zone_start == 19 {
        0
    } else {
        return Err(INVALID);
    };
    let offset_seconds: i64 = if value.ends_with('Z') {
        0
    } else {
        let hours = i64::from(field(
            zone_start.checked_add(1).ok_or(INVALID)?..zone_start.checked_add(3).ok_or(INVALID)?,
        )?);
        let minutes = i64::from(field(
            zone_start.checked_add(4).ok_or(INVALID)?..zone_start.checked_add(6).ok_or(INVALID)?,
        )?);
        if hours > 23 || minutes > 59 {
            return Err(INVALID);
        }
        let mag = hours
            .checked_mul(3_600)
            .and_then(|s| s.checked_add(minutes.checked_mul(60)?))
            .ok_or(INVALID)?;
        if bytes.get(zone_start) == Some(&b'-') {
            mag.checked_neg().ok_or(INVALID)?
        } else {
            mag
        }
    };
    let date = calendar_date(bytes).ok_or(INVALID)?;
    let time = JiffTime::new(
        i8::try_from(hour).map_err(|_err| INVALID)?,
        i8::try_from(minute).map_err(|_err| INVALID)?,
        i8::try_from(second).map_err(|_err| INVALID)?,
        i32::try_from(nanos).map_err(|_err| INVALID)?,
    )
    .map_err(|_err| INVALID)?;
    let of_day = i64::from(time.hour())
        .checked_mul(3_600)
        .and_then(|s| s.checked_add(i64::from(time.minute()).checked_mul(60)?))
        .and_then(|s| s.checked_add(i64::from(time.second())))
        .and_then(|s| s.checked_sub(offset_seconds))
        .ok_or(INVALID)?;
    let days = Span::new()
        .try_days(of_day.div_euclid(86_400))
        .map_err(|_err| INVALID)?;
    let of_day = of_day.rem_euclid(86_400);
    let utc_time = JiffTime::new(
        i8::try_from(of_day.div_euclid(3_600)).map_err(|_err| INVALID)?,
        i8::try_from(of_day.rem_euclid(3_600).div_euclid(60)).map_err(|_err| INVALID)?,
        i8::try_from(of_day.rem_euclid(60)).map_err(|_err| INVALID)?,
        time.subsec_nanosecond(),
    )
    .map_err(|_err| INVALID)?;
    let utc = date
        .checked_add(days)
        .map_err(|_err| INVALID)?
        .to_datetime(utc_time);
    if !(0..=9_999).contains(&utc.year()) {
        return Err(INVALID);
    }
    Ok(utc)
}

const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i128 = 86_400;

/// Earliest representable UTC instant in years `0001..=9999`
/// (`0001-01-01T00:00:00.000000000Z`) in nanoseconds since Unix epoch.
pub const INSTANT_MIN_NANOS: i128 = -62_135_596_800_000_000_000;

/// Latest representable UTC instant in years `0001..=9999`
/// (`9999-12-31T23:59:59.999999999Z`) in nanoseconds since Unix epoch.
pub const INSTANT_MAX_NANOS: i128 = 253_402_300_799_999_999_999;

/// Explicit disambiguation policy for local wall-clock times during a DST
/// fall-back fold. Nonexistent spring-forward gaps are always refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DstPolicy {
    /// Refuse ambiguous fall-back wall times with [`TrapKind::AmbiguousLocalTime`].
    Reject,
    /// Select the earlier UTC instant (pre-transition offset).
    Earlier,
    /// Select the later UTC instant (post-transition offset).
    Later,
}

impl DstPolicy {
    /// Parse a wire DST policy identifier (`"reject"`, `"earlier"`, or `"later"`).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "reject" => Some(Self::Reject),
            "earlier" => Some(Self::Earlier),
            "later" => Some(Self::Later),
            _ => None,
        }
    }

    /// Canonical wire spelling of this policy.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Earlier => "earlier",
            Self::Later => "later",
        }
    }
}

/// Resolves an offset-free local wall-clock timestamp `YYYY-MM-DDTHH:MM:SS[.f{1..9}]`
/// in years `0001..=9999` against the pinned offline IANA `2025b` database under
/// `policy`, returning signed UTC nanoseconds since the Unix epoch.
///
/// Nonexistent spring-forward wall times always trap with
/// [`TrapKind::NonexistentLocalTime`]. Ambiguous fall-back wall times trap with
/// [`TrapKind::AmbiguousLocalTime`] under [`DstPolicy::Reject`]. UTC shifts
/// outside years `0001..=9999` trap with [`TrapKind::DateOverflow`].
///
/// # Errors
///
/// [`TrapKind::InvalidLocalTimestamp`], [`TrapKind::InvalidTimezone`],
/// [`TrapKind::NonexistentLocalTime`], [`TrapKind::AmbiguousLocalTime`], or
/// [`TrapKind::DateOverflow`].
pub fn resolve_local_timestamp(
    local_wall_time: &str,
    iana_timezone: &str,
    policy: DstPolicy,
) -> Result<i128, TrapKind> {
    let wall = parse_local_wall_time(local_wall_time)?;
    let timezone = lookup_timezone(PinnedTzdb::v2025b(), iana_timezone)?;
    resolve_parsed(&wall, timezone, policy)
}

pub(crate) fn eval_resolve_local_timestamp(
    (local, zone, policy): (&Value, &Value, &Value),
    tzdb: &dyn TimeZoneResolver,
) -> Result<Value, Fault> {
    let (Value::Text(local), Value::Text(zone), Value::Text(policy_text)) = (local, zone, policy)
    else {
        return Err(Fault::Shape);
    };
    let wall = parse_local_wall_time(local).map_err(Fault::Trap)?;
    let timezone = lookup_timezone(tzdb, zone).map_err(Fault::Trap)?;
    let policy =
        DstPolicy::parse(policy_text).ok_or(Fault::Trap(TrapKind::InvalidLocalTimestamp))?;
    resolve_parsed(&wall, timezone, policy)
        .map(Value::Instant)
        .map_err(Fault::Trap)
}

fn lookup_timezone<'a>(
    tzdb: &'a dyn TimeZoneResolver,
    iana_timezone: &str,
) -> Result<&'a TimeZone, TrapKind> {
    if iana_timezone == FORBIDDEN_FACTORY_ZONE {
        return Err(TrapKind::InvalidTimezone);
    }
    tzdb.timezone(iana_timezone)
        .ok_or(TrapKind::InvalidTimezone)
}

struct ParsedLocal {
    date: Date,
    hour: u8,
    minute: u8,
    second: u8,
    nanos: u32,
    jiff: JiffDateTime,
}

fn resolve_parsed(
    wall: &ParsedLocal,
    timezone: &TimeZone,
    policy: DstPolicy,
) -> Result<i128, TrapKind> {
    let offset = match timezone.to_ambiguous_timestamp(wall.jiff).offset() {
        AmbiguousOffset::Unambiguous { offset } => offset,
        AmbiguousOffset::Gap { .. } => return Err(TrapKind::NonexistentLocalTime),
        AmbiguousOffset::Fold { before, after } => match policy {
            DstPolicy::Reject => return Err(TrapKind::AmbiguousLocalTime),
            DstPolicy::Earlier => before,
            DstPolicy::Later => after,
        },
    };
    let local_days = days_from_civil(
        i64::from(wall.date.year()),
        u32::from(wall.date.month()),
        u32::from(wall.date.day()),
    )
    .ok_or(TrapKind::DateOverflow)?;
    let secs_of_day = i128::from(wall.hour)
        .checked_mul(3_600)
        .and_then(|secs| secs.checked_add(i128::from(wall.minute).checked_mul(60)?))
        .and_then(|secs| secs.checked_add(i128::from(wall.second)))
        .ok_or(TrapKind::DateOverflow)?;
    let utc_secs = i128::from(local_days)
        .checked_mul(SECS_PER_DAY)
        .and_then(|secs| secs.checked_add(secs_of_day))
        .and_then(|secs| secs.checked_sub(i128::from(offset.seconds())))
        .ok_or(TrapKind::DateOverflow)?;
    let utc_nanos = utc_secs
        .checked_mul(NANOS_PER_SEC)
        .and_then(|nanos| nanos.checked_add(i128::from(wall.nanos)))
        .ok_or(TrapKind::DateOverflow)?;
    if !(INSTANT_MIN_NANOS..=INSTANT_MAX_NANOS).contains(&utc_nanos) {
        return Err(TrapKind::DateOverflow);
    }
    Ok(utc_nanos)
}

fn parse_local_wall_time(value: &str) -> Result<ParsedLocal, TrapKind> {
    const INVALID: TrapKind = TrapKind::InvalidLocalTimestamp;
    let bytes = value.as_bytes();
    if !(19..=29).contains(&bytes.len())
        || !value.is_ascii()
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return Err(INVALID);
    }
    let field = |range: Range<usize>| parse_digits(bytes, range).ok_or(INVALID);
    let year = u16::try_from(field(0..4)?).map_err(|_error| INVALID)?;
    let month = u8::try_from(field(5..7)?).map_err(|_error| INVALID)?;
    let day = u8::try_from(field(8..10)?).map_err(|_error| INVALID)?;
    let date = Date::new(year, month, day).ok_or(INVALID)?;

    let hour = u8::try_from(field(11..13)?).map_err(|_error| INVALID)?;
    let minute = u8::try_from(field(14..16)?).map_err(|_error| INVALID)?;
    let second = u8::try_from(field(17..19)?).map_err(|_error| INVALID)?;
    let nanos = if bytes.len() > 19 {
        if bytes.get(19) != Some(&b'.') {
            return Err(INVALID);
        }
        let frac_len = bytes.len().checked_sub(20).ok_or(INVALID)?;
        if !(1..=9).contains(&frac_len) {
            return Err(INVALID);
        }
        let exp = u32::try_from(9_usize.checked_sub(frac_len).ok_or(INVALID)?)
            .map_err(|_error| INVALID)?;
        let scale = 10_u32.checked_pow(exp).ok_or(INVALID)?;
        field(20..bytes.len())?.checked_mul(scale).ok_or(INVALID)?
    } else {
        0
    };

    let jiff_date = JiffDate::new(
        i16::try_from(date.year()).map_err(|_error| INVALID)?,
        i8::try_from(date.month()).map_err(|_error| INVALID)?,
        i8::try_from(date.day()).map_err(|_error| INVALID)?,
    )
    .map_err(|_error| INVALID)?;
    let jiff_time = JiffTime::new(
        i8::try_from(hour).map_err(|_error| INVALID)?,
        i8::try_from(minute).map_err(|_error| INVALID)?,
        i8::try_from(second).map_err(|_error| INVALID)?,
        i32::try_from(nanos).map_err(|_error| INVALID)?,
    )
    .map_err(|_error| INVALID)?;
    Ok(ParsedLocal {
        date,
        hour,
        minute,
        second,
        nanos,
        jiff: jiff_date.to_datetime(jiff_time),
    })
}

fn parse_digits(bytes: &[u8], range: Range<usize>) -> Option<u32> {
    let field = bytes.get(range)?;
    if field.is_empty() || !field.iter().all(u8::is_ascii_digit) {
        return None;
    }
    field.iter().try_fold(0_u32, |acc, digit| {
        acc.checked_mul(10)?
            .checked_add(u32::from(digit.checked_sub(b'0')?))
    })
}
