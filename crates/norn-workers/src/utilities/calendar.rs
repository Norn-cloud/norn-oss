use std::collections::BTreeSet;

use icu_calendar::{
    Date,
    cal::{Hijri, Iso},
};
use jiff::{
    Timestamp,
    civil::{Date as CivilDate, Weekday},
};
use rrule::RRuleSet;
use serde::{Deserialize, Serialize};

use crate::{Result, ResultExt as _, WorkerError, invalid};

#[derive(Clone, Debug)]
pub struct BusinessCalendar {
    pub weekend: Vec<Weekday>,
    pub holidays: BTreeSet<CivilDate>,
}

impl BusinessCalendar {
    fn is_holiday(&self, date: CivilDate) -> bool {
        self.holidays.contains(&date)
    }

    #[must_use]
    pub fn is_business_day(&self, date: CivilDate) -> bool {
        !self.weekend.contains(&date.weekday()) && !self.is_holiday(date)
    }

    /// Move by business days, excluding the starting date for either direction.
    pub fn add_business_days(&self, mut date: CivilDate, days: i32) -> Result<CivilDate> {
        let mut remaining = days.unsigned_abs();
        if remaining > 10_000 {
            return Err(WorkerError::Limit("business-day offset"));
        }
        let weekend_mask = self
            .weekend
            .iter()
            .fold(0_u8, |mask, &day| mask | weekday_bit(day));
        for _ in 0..36_600 {
            if remaining == 0 {
                return Ok(date);
            }
            date = if days < 0 {
                date.yesterday()
            } else {
                date.tomorrow()
            }
            .or_invalid("calendar")?;
            if weekend_mask & weekday_bit(date.weekday()) == 0 && !self.is_holiday(date) {
                remaining = remaining.saturating_sub(1);
            }
        }
        Err(WorkerError::Limit("business-day search"))
    }
}

fn weekday_bit(day: Weekday) -> u8 {
    1_u8.wrapping_shl(u32::from(day.to_monday_zero_offset().unsigned_abs()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HijriDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl HijriDate {
    /// Convert using the published Umm al-Qura range (1300–1600 AH).
    pub fn from_gregorian(date: CivilDate) -> Result<Self> {
        let month = u8::try_from(date.month()).or_invalid("Gregorian month")?;
        let day = u8::try_from(date.day()).or_invalid("Gregorian day")?;
        let date = Date::try_new_iso(i32::from(date.year()), month, day)
            .or_invalid("Gregorian date")?
            .to_calendar(Hijri::new_umm_al_qura());
        let year = date.year().extended_year();
        published_year(year)?;
        Ok(Self {
            year,
            month: date.month().ordinal,
            day: date.day_of_month().0,
        })
    }

    /// Reject dates outside the published calendar instead of approximating them.
    pub fn to_gregorian(self) -> Result<CivilDate> {
        published_year(self.year)?;
        let date = Date::try_new_hijri_with_calendar(
            self.year,
            self.month,
            self.day,
            Hijri::new_umm_al_qura(),
        )
        .or_invalid("Umm al-Qura date")?
        .to_calendar(Iso);
        let year = i16::try_from(date.year().extended_year()).or_invalid("Gregorian year")?;
        let month = i8::try_from(date.month().ordinal).or_invalid("Gregorian month")?;
        let day = i8::try_from(date.day_of_month().0).or_invalid("Gregorian day")?;
        CivilDate::new(year, month, day).or_invalid("Gregorian date")
    }
}

fn published_year(year: i32) -> Result<()> {
    if !(1300..=1600).contains(&year) {
        return Err(invalid("Umm al-Qura date", "outside 1300–1600 AH"));
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recurrences {
    pub occurrences: Vec<Timestamp>,
    pub completeness: Completeness,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Completeness {
    Complete,
    Limited,
}

/// Expand an RFC 5545 DTSTART/RRULE/RDATE/EXDATE set with a bounded result.
/// Named time zones and their daylight-saving transitions are resolved by the
/// recurrence library before converting the result to UTC.
pub fn expand_recurrence(rules: &str, max_results: u16) -> Result<Recurrences> {
    if rules.len() > 8192 || max_results == 0 || max_results > 4096 {
        return Err(WorkerError::Limit("recurrence size"));
    }
    let rules = rules
        .parse::<RRuleSet>()
        .or_invalid("RFC 5545 recurrence")?;
    let mut dates = rules.get_rdate().clone();
    if rules.get_rrule().is_empty() && !dates.is_empty() {
        dates.push(*rules.get_dt_start());
    }
    dates.sort_unstable();
    dates.dedup();

    let limit = max_results.saturating_add(1);
    let explicit = rules
        .clone()
        .set_rrules(Vec::new())
        .set_rdates(dates)
        .all(limit);
    let mut timestamps: std::collections::BTreeSet<_> = explicit
        .dates
        .into_iter()
        .map(|date| date.timestamp())
        .collect();
    let mut limited = explicit.limited;
    for rule in rules.get_rrule() {
        let result = rules
            .clone()
            .set_rrules(vec![rule.clone()])
            .set_rdates(Vec::new())
            .all(limit);
        limited |= result.limited;
        for date in result.dates {
            timestamps.insert(date.timestamp());
            if timestamps.len() > usize::from(limit) {
                timestamps.pop_last();
            }
        }
    }
    let completeness = if limited || timestamps.len() > usize::from(max_results) {
        Completeness::Limited
    } else {
        Completeness::Complete
    };
    let occurrences = timestamps
        .into_iter()
        .take(usize::from(max_results))
        .map(|seconds| Timestamp::from_second(seconds).or_invalid("UTC recurrence"))
        .collect::<Result<_>>()?;
    Ok(Recurrences {
        occurrences,
        completeness,
    })
}
