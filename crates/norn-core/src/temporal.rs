#![doc = " Deterministic Ring-0 local timestamp resolution (`ResolveLocalTimestamp`)"]
#![doc = " over proleptic Gregorian years `0001..=9999` and the pinned offline `2025b`"]
#![doc = " IANA timezone database."]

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

#[doc = " Operational default IANA timezone database release (`2025b`) for naming-series"]
#[doc = " allocation and local timestamp resolution provenance."]
pub const NAMING_SERIES_TZDB_VERSION: &str = TZDB_RELEASE_2025B;

#[doc = " A temporal value did not satisfy the supported wire representation."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemporalError {
    #[doc = " The value is not a real calendar date in `YYYY-MM-DD` form."]
    InvalidDate,
    #[doc = " The value is not a supported RFC 3339 timestamp with a known offset."]
    InvalidTimestamp,
    #[doc = " The supplied timezone is absent from the pinned IANA timezone data."]
    InvalidTimezone,
    #[doc = " The instant does not resolve to a date with a four-digit year."]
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

#[doc = " A local calendar date used to render naming-series date placeholders."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamingSeriesDate {
    #[doc = " Four-digit proleptic-Gregorian year."]
    pub year: u16,
    #[doc = " Month number, from 1 through 12."]
    pub month: u8,
    #[doc = " Day number in the local month."]
    pub day: u8,
}

#[doc = " Validates a declared timezone against the operational default IANA tzdb"]
#[doc = " bundle (`2025b`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`TemporalError::InvalidTimezone`] when the timezone is not present."]
pub fn validate_timezone(timezone: &str) -> Result<(), TemporalError> {
    lookup_timezone(PinnedTzdb::v2025b(), timezone)
        .map(|_| ())
        .map_err(|_err| TemporalError::InvalidTimezone)
}

#[doc = " Converts a supplied Unix epoch-millisecond commit instant to a local date"]
#[doc = " using the operational default IANA tzdb bundle (`2025b`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`TemporalError::InvalidTimezone`] for an unknown IANA timezone, or"]
#[doc = " [`TemporalError::InstantOutOfRange`] if the instant cannot be represented."]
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

#[doc = " Validates the exact `EntityIR` calendar-date representation (`YYYY-MM-DD`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`TemporalError::InvalidDate`] when the spelling or day is invalid."]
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

#[doc = " Parses an RFC 3339 timestamp and returns its canonical UTC instant."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`TemporalError::InvalidTimestamp`] when the spelling, calendar"]
#[doc = " value, offset, precision, or normalized UTC year is unsupported."]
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

#[doc = " The exact UTC ordering key `(seconds, nanos)` of an admitted RFC 3339 timestamp."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`TemporalError::InvalidTimestamp`] for unsupported timestamps."]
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

#[doc = " Earliest representable UTC instant in years `0001..=9999`"]
#[doc = " (`0001-01-01T00:00:00.000000000Z`) in nanoseconds since Unix epoch."]
pub const INSTANT_MIN_NANOS: i128 = -62_135_596_800_000_000_000;

#[doc = " Latest representable UTC instant in years `0001..=9999`"]
#[doc = " (`9999-12-31T23:59:59.999999999Z`) in nanoseconds since Unix epoch."]
pub const INSTANT_MAX_NANOS: i128 = 253_402_300_799_999_999_999;

#[doc = " Explicit disambiguation policy for local wall-clock times during a DST"]
#[doc = " fall-back fold. Nonexistent spring-forward gaps are always refused."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DstPolicy {
    #[doc = " Refuse ambiguous fall-back wall times with [`TrapKind::AmbiguousLocalTime`]."]
    Reject,
    #[doc = " Select the earlier UTC instant (pre-transition offset)."]
    Earlier,
    #[doc = " Select the later UTC instant (post-transition offset)."]
    Later,
}

impl DstPolicy {
    #[doc = " Parse a wire DST policy identifier (`\"reject\"`, `\"earlier\"`, or `\"later\"`)."]
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "reject" => Some(Self::Reject),
            "earlier" => Some(Self::Earlier),
            "later" => Some(Self::Later),
            _ => None,
        }
    }

    #[doc = " Canonical wire spelling of this policy."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Earlier => "earlier",
            Self::Later => "later",
        }
    }
}

#[doc = " Resolves an offset-free local wall-clock timestamp `YYYY-MM-DDTHH:MM:SS[.f{1..9}]`"]
#[doc = " in years `0001..=9999` against the pinned offline IANA `2025b` database under"]
#[doc = " `policy`, returning signed UTC nanoseconds since the Unix epoch."]
#[doc = ""]
#[doc = " Nonexistent spring-forward wall times always trap with"]
#[doc = " [`TrapKind::NonexistentLocalTime`]. Ambiguous fall-back wall times trap with"]
#[doc = " [`TrapKind::AmbiguousLocalTime`] under [`DstPolicy::Reject`]. UTC shifts"]
#[doc = " outside years `0001..=9999` trap with [`TrapKind::DateOverflow`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`TrapKind::InvalidLocalTimestamp`], [`TrapKind::InvalidTimezone`],"]
#[doc = " [`TrapKind::NonexistentLocalTime`], [`TrapKind::AmbiguousLocalTime`], or"]
#[doc = " [`TrapKind::DateOverflow`]."]
pub fn resolve_local_timestamp(
    local_wall_time: &str,
    iana_timezone: &str,
    policy: DstPolicy,
) -> Result<i128, TrapKind> {
    let wall = parse_local_wall_time(local_wall_time)?;
    let timezone = lookup_timezone(PinnedTzdb::v2025b(), iana_timezone)?;
    resolve_parsed(&wall, timezone, policy)
}

#[doc = " Resolves the first valid UTC instant (in Unix epoch milliseconds) of the"]
#[doc = " local calendar day strictly following an inclusive `YYYY-MM-DD` calendar"]
#[doc = " date in `iana_timezone`, using the operational default IANA tzdb bundle"]
#[doc = " (`2025b`)."]
#[doc = ""]
#[doc = " Explicitly handles DST transitions at local midnight:"]
#[doc = " - Skipped local midnight (spring-forward gap): selects the exact first valid"]
#[doc = "   instant immediately after the gap, never before the end of `inclusive_date`."]
#[doc = " - Repeated local midnight (fall-back fold): selects the earlier occurrence"]
#[doc = "   of the following day's midnight unless a subsequent transition returns to"]
#[doc = "   `inclusive_date`, in which case it selects the later occurrence so expiry"]
#[doc = "   never fires before `inclusive_date` ends."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`TemporalError::InvalidDate`] for a malformed or non-existent"]
#[doc = " calendar date, [`TemporalError::InvalidTimezone`] for an unknown or"]
#[doc = " forbidden timezone, or [`TemporalError::InstantOutOfRange`] when the"]
#[doc = " following day overflows year `9999` or resolves before the Unix epoch."]
pub fn resolve_next_local_day_start_millis(
    inclusive_date: &str,
    iana_timezone: &str,
) -> Result<u64, TemporalError> {
    resolve_next_local_day_start_millis_in(inclusive_date, iana_timezone, PinnedTzdb::v2025b())
}

#[doc = " Resolves the first valid UTC instant (in Unix epoch milliseconds) of the"]
#[doc = " local calendar day strictly following an inclusive `YYYY-MM-DD` calendar"]
#[doc = " date in `iana_timezone`, using an explicit [`TimeZoneResolver`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`TemporalError::InvalidDate`], [`TemporalError::InvalidTimezone`],"]
#[doc = " or [`TemporalError::InstantOutOfRange`]."]
pub fn resolve_next_local_day_start_millis_in(
    inclusive_date: &str,
    iana_timezone: &str,
    tzdb: &dyn TimeZoneResolver,
) -> Result<u64, TemporalError> {
    validate_date(inclusive_date)?;
    let date = calendar_date(inclusive_date.as_bytes()).ok_or(TemporalError::InvalidDate)?;
    if !(1..=9_999).contains(&date.year()) {
        return Err(TemporalError::InstantOutOfRange);
    }
    let next_date = date
        .tomorrow()
        .map_err(|_error| TemporalError::InstantOutOfRange)?;
    if !(1..=9_999).contains(&next_date.year()) {
        return Err(TemporalError::InstantOutOfRange);
    }
    let timezone =
        lookup_timezone(tzdb, iana_timezone).map_err(|_err| TemporalError::InvalidTimezone)?;
    let local_midnight = next_date.to_datetime(JiffTime::MIN);
    let utc_secs = match timezone.to_ambiguous_timestamp(local_midnight).offset() {
        AmbiguousOffset::Unambiguous { offset } => {
            utc_second_at_midnight(next_date, offset.seconds())?
        }
        AmbiguousOffset::Gap { before, after } => {
            let probe_secs = utc_second_at_midnight(next_date, after.seconds())?;
            let upper_secs = utc_second_at_midnight(next_date, before.seconds())?;
            if let Ok(probe) = Timestamp::from_second(probe_secs)
                && let Some(transition) = timezone
                    .following(probe)
                    .take_while(|tr| tr.timestamp().as_second() <= upper_secs)
                    .find(|tr| timezone.to_datetime(tr.timestamp()).date() >= next_date)
            {
                transition.timestamp().as_second()
            } else {
                upper_secs
            }
        }
        AmbiguousOffset::Fold { before, after } => {
            let earlier = utc_second_at_midnight(next_date, before.seconds())?;
            let later = utc_second_at_midnight(next_date, after.seconds())?;
            let returns_to_inclusive_date = Timestamp::from_second(earlier)
                .ok()
                .and_then(|ts| timezone.following(ts).next())
                .is_some_and(|tr| {
                    tr.timestamp().as_second() <= later
                        && timezone.to_datetime(tr.timestamp()).date() <= date
                });
            if returns_to_inclusive_date {
                later
            } else {
                earlier
            }
        }
    };
    let utc_millis = i128::from(utc_secs)
        .checked_mul(1_000)
        .ok_or(TemporalError::InstantOutOfRange)?;
    let utc_nanos = utc_millis
        .checked_mul(1_000_000)
        .ok_or(TemporalError::InstantOutOfRange)?;
    if !(INSTANT_MIN_NANOS..=INSTANT_MAX_NANOS).contains(&utc_nanos) {
        return Err(TemporalError::InstantOutOfRange);
    }
    u64::try_from(utc_millis).map_err(|_error| TemporalError::InstantOutOfRange)
}

fn utc_second_at_midnight(date: JiffDate, offset_seconds: i32) -> Result<i64, TemporalError> {
    let local_days = days_from_civil(
        i64::from(date.year()),
        u32::try_from(date.month()).map_err(|_error| TemporalError::InstantOutOfRange)?,
        u32::try_from(date.day()).map_err(|_error| TemporalError::InstantOutOfRange)?,
    )
    .ok_or(TemporalError::InstantOutOfRange)?;
    local_days
        .checked_mul(86_400)
        .and_then(|secs| secs.checked_sub(i64::from(offset_seconds)))
        .ok_or(TemporalError::InstantOutOfRange)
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

#[cfg(test)]
mod tests {
    use super::{
        NamingSeriesDate, TemporalError, naming_series_date_at, resolve_next_local_day_start_millis,
    };

    type DayBoundaryCase = (
        &'static str,
        &'static str,
        u64,
        (u16, u8, u8),
        (u16, u8, u8),
    );

    const DAY_BOUNDARY_CASES: &[DayBoundaryCase] = &[
        (
            "2026-06-15",
            "UTC",
            1_781_568_000_000_u64,
            (2026, 6, 15),
            (2026, 6, 16),
        ),
        (
            "2026-06-15",
            "America/New_York",
            1_781_582_400_000_u64,
            (2026, 6, 15),
            (2026, 6, 16),
        ),
        (
            "2026-06-15",
            "Africa/Cairo",
            1_781_557_200_000_u64,
            (2026, 6, 15),
            (2026, 6, 16),
        ),
        (
            "2024-02-28",
            "America/New_York",
            1_709_182_800_000_u64,
            (2024, 2, 28),
            (2024, 2, 29),
        ),
        (
            "2024-02-29",
            "America/New_York",
            1_709_269_200_000_u64,
            (2024, 2, 29),
            (2024, 3, 1),
        ),
        (
            "2026-03-07",
            "America/Havana",
            1_772_946_000_000_u64,
            (2026, 3, 7),
            (2026, 3, 8),
        ),
        (
            "2018-11-03",
            "America/Sao_Paulo",
            1_541_300_400_000_u64,
            (2018, 11, 3),
            (2018, 11, 4),
        ),
        (
            "2026-04-23",
            "Africa/Cairo",
            1_776_981_600_000_u64,
            (2026, 4, 23),
            (2026, 4, 24),
        ),
        (
            "2011-12-29",
            "Pacific/Apia",
            1_325_239_200_000_u64,
            (2011, 12, 29),
            (2011, 12, 31),
        ),
        (
            "2026-10-31",
            "America/Havana",
            1_793_505_600_000_u64,
            (2026, 10, 31),
            (2026, 11, 1),
        ),
        (
            "2026-10-29",
            "Africa/Cairo",
            1_793_311_200_000_u64,
            (2026, 10, 29),
            (2026, 10, 30),
        ),
        ("1969-12-31", "UTC", 0_u64, (1969, 12, 31), (1970, 1, 1)),
        (
            "1969-12-31",
            "America/New_York",
            18_000_000_u64,
            (1969, 12, 31),
            (1970, 1, 1),
        ),
    ];

    #[test]
    fn resolve_next_local_day_start_handles_normal_dst_skipped_and_repeated_midnights() {
        for &(inclusive, tz, expected_ms, (iy, im, id), (ny, nm, nd)) in DAY_BOUNDARY_CASES {
            let resolved = resolve_next_local_day_start_millis(inclusive, tz)
                .unwrap_or_else(|e| panic!("{inclusive} in {tz}: {e}"));
            assert_eq!(resolved, expected_ms, "{inclusive} in {tz}");
            let before_ms = i64::try_from(resolved).unwrap().checked_sub(1).unwrap();
            assert_eq!(
                naming_series_date_at(before_ms, tz).unwrap(),
                NamingSeriesDate {
                    year: iy,
                    month: im,
                    day: id,
                },
                "1ms before boundary must stay on inclusive date {inclusive} in {tz}"
            );
            assert_eq!(
                naming_series_date_at(i64::try_from(resolved).unwrap(), tz).unwrap(),
                NamingSeriesDate {
                    year: ny,
                    month: nm,
                    day: nd,
                },
                "boundary instant must land on next local day for {inclusive} in {tz}"
            );
        }
    }

    #[test]
    fn resolve_next_local_day_start_rejects_invalid_dates_timezones_and_ranges() {
        assert_eq!(
            resolve_next_local_day_start_millis("2026-02-29", "UTC"),
            Err(TemporalError::InvalidDate)
        );
        assert_eq!(
            resolve_next_local_day_start_millis("2026-13-01", "UTC"),
            Err(TemporalError::InvalidDate)
        );
        assert_eq!(
            resolve_next_local_day_start_millis("2026-06-15T00:00:00Z", "UTC"),
            Err(TemporalError::InvalidDate)
        );
        assert_eq!(
            resolve_next_local_day_start_millis("2026-06-15", "Mars/Olympus"),
            Err(TemporalError::InvalidTimezone)
        );
        assert_eq!(
            resolve_next_local_day_start_millis("2026-06-15", "Factory"),
            Err(TemporalError::InvalidTimezone)
        );
        assert_eq!(
            resolve_next_local_day_start_millis("9999-12-31", "UTC"),
            Err(TemporalError::InstantOutOfRange)
        );
        assert_eq!(
            resolve_next_local_day_start_millis("1969-12-30", "UTC"),
            Err(TemporalError::InstantOutOfRange)
        );
        assert_eq!(
            resolve_next_local_day_start_millis("0000-12-31", "UTC"),
            Err(TemporalError::InstantOutOfRange)
        );
    }
}
