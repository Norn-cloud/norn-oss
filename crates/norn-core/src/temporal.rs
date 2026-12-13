//! Deterministic Ring-0 local timestamp resolution (`ResolveLocalTimestamp`)
//! over proleptic Gregorian years `0001..=9999` and the pinned offline `2025b`
//! IANA timezone database.

use std::ops::Range;

use jiff::civil::{Date as JiffDate, DateTime as JiffDateTime, Time as JiffTime};
use jiff::tz::{AmbiguousOffset, TimeZone};
use norn_ir::calendar::days_from_civil;
use norn_ir::v2::core::TrapKind;

use crate::abs::Fault;
use crate::tzdb::{FORBIDDEN_FACTORY_ZONE, PinnedTzdb, TimeZoneResolver};
use crate::value::{Date, Value};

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
