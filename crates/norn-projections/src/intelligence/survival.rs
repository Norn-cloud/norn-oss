//! Compile lifecycle outcomes into a bitemporally bounded survival curve.

use norn_ir::LifecycleOutcome;
use serde::{Deserialize, Serialize};

use crate::data_science::{CensoredObservation, SurvivalCurve, kaplan_meier};

use super::{IntelligenceError, Receipt, Snapshot, invalid, receipt, unique};

/// Timestamped evidence available from the lifecycle history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct LifecycleTimestamp {
    pub observed_at_ms: i64,
    pub recorded_at_ms: i64,
}

/// A candidate lifecycle ending. Resting is an intermediate state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct Ending {
    pub timestamp: LifecycleTimestamp,
    pub outcome: LifecycleOutcome,
}

/// A lifecycle run with independently timestamped birth and ending evidence.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct LifecycleRun {
    pub id: String,
    pub birth: LifecycleTimestamp,
    pub ending: Option<Ending>,
}

/// The event-time cutoff, knowledge cutoff and per-run follow-up limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct ObservationWindow {
    pub observed_through_ms: i64,
    pub recorded_through_ms: i64,
    pub horizon_ms: u64,
}

impl ObservationWindow {
    fn admits(self, timestamp: LifecycleTimestamp) -> bool {
        timestamp.observed_at_ms <= self.observed_through_ms
            && timestamp.recorded_at_ms <= self.recorded_through_ms
    }
}

/// Right-censored time to any final lifecycle outcome, measured in milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SurvivalAnalysis {
    pub window: ObservationWindow,
    pub curve: SurvivalCurve,
}

/// Estimate all-cause survival from lifecycle runs visible at the declared cutoffs.
pub fn project(
    snapshot: &Snapshot,
    window: ObservationWindow,
    runs: &[LifecycleRun],
) -> Result<Receipt<SurvivalAnalysis>, IntelligenceError> {
    if window.horizon_ms == 0 || window.horizon_ms > (1_u64 << 53) {
        return Err(invalid(
            "survival horizon must be positive and exactly representable",
        ));
    }
    let mut visible: Vec<_> = runs.iter().filter(|run| window.admits(run.birth)).collect();
    visible.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    unique(visible.iter().map(|run| run.id.as_str()))?;
    let observations: Vec<_> = visible
        .into_iter()
        .map(|run| observation(window, run))
        .collect::<Result<_, _>>()?;
    let curve = kaplan_meier(&observations).map_err(|error| invalid(error.to_string()))?;
    let inputs: Vec<_> = observations
        .iter()
        .map(|entry| (&entry.id, entry.duration, entry.event_observed))
        .collect();
    receipt(
        b"norn.intelligence.survival.v1\0",
        snapshot,
        &(window, inputs),
        SurvivalAnalysis { window, curve },
    )
}

fn observation(
    window: ObservationWindow,
    run: &LifecycleRun,
) -> Result<CensoredObservation, IntelligenceError> {
    let birth = run.birth.observed_at_ms;
    let censoring = window
        .observed_through_ms
        .abs_diff(birth)
        .min(window.horizon_ms);
    let ending = run
        .ending
        .filter(|ending| ending.outcome.is_final() && window.admits(ending.timestamp));
    let event_duration = ending
        .map(|ending| {
            let time = ending.timestamp.observed_at_ms;
            if time < birth {
                return Err(invalid("lifecycle ending precedes birth"));
            }
            Ok(time.abs_diff(birth))
        })
        .transpose()?
        .filter(|duration| *duration <= censoring);
    let duration = event_duration.unwrap_or(censoring);
    let high = u32::try_from(duration >> 32).map_err(|_error| IntelligenceError::Arithmetic)?;
    let low = u32::try_from(duration & u64::from(u32::MAX))
        .map_err(|_error| IntelligenceError::Arithmetic)?;
    Ok(CensoredObservation {
        id: run.id.clone(),
        duration: f64::from(high) * 4_294_967_296.0 + f64::from(low),
        event_observed: event_duration.is_some(),
        left_bound: None,
        right_bound: None,
    })
}
