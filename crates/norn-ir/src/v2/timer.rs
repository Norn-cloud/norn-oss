//! Typed schedule definitions for `norn.v2/1.0.0` action timers.
//!
//! Each timer declares either a fixed ISO 8601 duration (`after`) or a typed
//! deadline (`at`) derived from a bound record (such as the first valid instant
//! of the local calendar day following an inclusive `date` property in the
//! declared IANA timezone). Declaring both `after` and `at`, or neither, is
//! rejected fail-closed.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::entity_v2::object::PropertyId;

/// The `payload.type` of an enqueued v2 action timer.
pub const ACTION_TIMER_PAYLOAD_TYPE: &str = "norn.action.timer/v1";

/// Typed deadline derived from a bound object at action commit time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ActionTimerDeadline {
    /// First valid instant of the local calendar day strictly following the
    /// inclusive `YYYY-MM-DD` calendar date stored in `binding.property`,
    /// resolved against the pinned offline IANA timezone database.
    NextLocalDayStart {
        /// Bound action resource carrying the inclusive end date.
        binding: String,
        /// Calendar-date (`date`) property on `binding` naming the inclusive last valid day.
        property: PropertyId,
        /// Optional IANA timezone overriding the action/domain timezone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
}

/// Wire declaration of one v2 `action.timers` entry.
///
/// Exactly one of `after` (fixed ISO 8601 duration) or `at` (typed deadline)
/// must be present; declaring both or neither fails validation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionTimerSpec {
    /// Unique snake_case timer id within the declaring action.
    pub id: String,
    /// Fixed ISO 8601 duration (`P[nW][nD][T[nH][nM][nS]]`) added to turn time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Typed deadline derived from a bound object and resolved atomically with commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<ActionTimerDeadline>,
    /// Target v2 action id invoked when the timer falls due.
    pub action: String,
}

/// Resolved schedule variant after verifying exclusivity of `after` vs `at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionTimerSchedule<'a> {
    /// Fixed ISO 8601 duration after the commit's logical clock.
    After(&'a str),
    /// Typed deadline derived from a bound object.
    At(&'a ActionTimerDeadline),
}

/// Why an [`ActionTimerSpec`] schedule declaration is ambiguous or missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionTimerScheduleError {
    /// Neither `after` nor `at` was declared.
    MissingSchedule,
    /// Both `after` and `at` were declared simultaneously.
    AmbiguousSchedule,
}

impl ActionTimerSpec {
    /// Return the single schedule declared by this timer, refusing missing or
    /// ambiguous (`after` + `at`) declarations.
    ///
    /// # Errors
    ///
    /// Returns [`ActionTimerScheduleError::MissingSchedule`] if neither `after`
    /// nor `at` is set, or [`ActionTimerScheduleError::AmbiguousSchedule`] if
    /// both are set.
    pub fn schedule(&self) -> Result<ActionTimerSchedule<'_>, ActionTimerScheduleError> {
        match (self.after.as_deref(), self.at.as_ref()) {
            (Some(after), None) => Ok(ActionTimerSchedule::After(after)),
            (None, Some(at)) => Ok(ActionTimerSchedule::At(at)),
            (None, None) => Err(ActionTimerScheduleError::MissingSchedule),
            (Some(_), Some(_)) => Err(ActionTimerScheduleError::AmbiguousSchedule),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        ActionTimerDeadline, ActionTimerSchedule, ActionTimerScheduleError, ActionTimerSpec,
    };
    use crate::PropertyId;

    #[test]
    fn action_timer_spec_roundtrips_fixed_delay_and_day_boundary_schedules() {
        let fixed_json = json!({
            "id": "auto_expire",
            "after": "PT1H",
            "action": "till.expire",
        });
        let fixed: ActionTimerSpec = serde_json::from_value(fixed_json.clone()).unwrap();
        assert_eq!(fixed.schedule(), Ok(ActionTimerSchedule::After("PT1H")));
        assert_eq!(serde_json::to_value(&fixed).unwrap(), fixed_json);

        let deadline_json = json!({
            "id": "day_end_expire",
            "at": {
                "kind": "nextLocalDayStart",
                "binding": "pass",
                "property": "valid_through",
                "timezone": "America/New_York",
            },
            "action": "passes.expire",
        });
        let deadline: ActionTimerSpec = serde_json::from_value(deadline_json.clone()).unwrap();
        assert_eq!(
            deadline.schedule(),
            Ok(ActionTimerSchedule::At(
                &ActionTimerDeadline::NextLocalDayStart {
                    binding: "pass".to_owned(),
                    property: PropertyId("valid_through".to_owned()),
                    timezone: Some("America/New_York".to_owned()),
                }
            ))
        );
        assert_eq!(serde_json::to_value(&deadline).unwrap(), deadline_json);

        let ambiguous: ActionTimerSpec = serde_json::from_value(json!({
            "id": "both",
            "after": "PT1H",
            "at": {
                "kind": "nextLocalDayStart",
                "binding": "pass",
                "property": "valid_through",
            },
            "action": "passes.expire",
        }))
        .unwrap();
        assert_eq!(
            ambiguous.schedule(),
            Err(ActionTimerScheduleError::AmbiguousSchedule)
        );

        let missing: ActionTimerSpec = serde_json::from_value(json!({
            "id": "neither",
            "action": "passes.expire",
        }))
        .unwrap();
        assert_eq!(
            missing.schedule(),
            Err(ActionTimerScheduleError::MissingSchedule)
        );

        // Raw time strings as `at` must be rejected by typed deserialization.
        assert!(
            serde_json::from_value::<ActionTimerSpec>(json!({
                "id": "raw",
                "at": "2026-06-16T00:00:00Z",
                "action": "passes.expire",
            }))
            .is_err()
        );
    }
}
