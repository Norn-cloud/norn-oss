//! Bitemporal panel Difference-in-Differences around a Definition revision.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use statrs::distribution::{ContinuousCDF, StudentsT};

use super::{IntelligenceError, Receipt, Snapshot, count, finite, identifier, invalid, receipt};

/// Windows are equally wide and adjacent to the revision. Observations from
/// the revision instant enter the post-period.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Experiment {
    pub definition_id: String,
    pub revision_ms: i64,
    pub period_ms: i64,
    pub observed_through_ms: i64,
    pub as_of_ms: i64,
    pub confidence_bps: u16,
    /// Fixed unit membership. A unit appears in exactly one cohort.
    pub cohorts: BTreeMap<String, Cohort>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum Cohort {
    Treated,
    Control,
}

/// A governed outcome revision. Later known revisions replace earlier ones
/// at the same unit and observation timestamp.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Observation {
    pub unit_id: String,
    pub observed_at_ms: i64,
    pub recorded_at_ms: i64,
    pub outcome: f64,
}

/// Welch inference over unit-level changes in the balanced two-period panel.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Inference {
    pub standard_error: f64,
    pub degrees_of_freedom: f64,
    pub t_statistic: f64,
    pub two_sided_p_value: f64,
    pub confidence_interval: (f64, f64),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Estimate {
    pub treatment_effect: f64,
    pub treated_units: usize,
    pub control_units: usize,
    /// Absent for fewer than two units per cohort or degenerate variance.
    pub inference: Option<Inference>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Warning {
    UnmeasuredConfounding,
    SmallSample,
    IncompletePanel,
    InferenceUnavailable,
    PreTrendsUnavailable,
    PreTrendsDiffer,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DifferenceInDifferences {
    pub effect: Estimate,
    /// Placebo intervention between the two pre-periods using the main panel.
    pub pre_trends: Option<Estimate>,
    pub excluded_units: usize,
    pub warnings: BTreeSet<Warning>,
}

type KnownOutcomes<'a> = BTreeMap<(&'a str, i64), &'a Observation>;

/// Estimate the mean difference of paired unit changes. Every unit receives
/// equal weight. Multiple observations in one unit-period are averaged first.
pub fn project(
    snapshot: &Snapshot,
    experiment: &Experiment,
    observations: &[Observation],
) -> Result<Receipt<DifferenceInDifferences>, IntelligenceError> {
    identifier(&experiment.definition_id)?;
    let period = experiment.period_ms;
    let revision = experiment.revision_ms;
    let early_end = revision
        .checked_sub(period)
        .ok_or(IntelligenceError::Arithmetic)?;
    let early_start = early_end
        .checked_sub(period)
        .ok_or(IntelligenceError::Arithmetic)?;
    let post_end = revision
        .checked_add(period)
        .ok_or(IntelligenceError::Arithmetic)?;
    if period <= 0
        || !matches!(experiment.confidence_bps, 1..=9999)
        || experiment.observed_through_ms < post_end.saturating_sub(1)
        || experiment.as_of_ms < experiment.observed_through_ms
    {
        return Err(invalid(
            "invalid experiment windows, as-of cutoff or confidence",
        ));
    }
    for id in experiment.cohorts.keys() {
        identifier(id)?;
    }

    let known = known_outcomes(experiment, observations, early_start..post_end)?;
    let mut panel = BTreeMap::<_, Periods>::new();
    for (&(unit, observed), item) in &known {
        let periods = panel.entry(unit).or_default();
        let outcomes = if observed < early_end {
            &mut periods.early_pre
        } else if observed < revision {
            &mut periods.pre
        } else {
            &mut periods.post
        };
        outcomes.push(item.outcome);
    }

    let mut main = Changes::default();
    let mut placebo = Changes::default();
    let mut excluded = 0_usize;
    for (unit, &cohort) in &experiment.cohorts {
        let Some(periods) = panel.get(unit.as_str()) else {
            excluded = excluded.saturating_add(1);
            continue;
        };
        let (Some(pre), Some(post)) = (mean(&periods.pre)?, mean(&periods.post)?) else {
            excluded = excluded.saturating_add(1);
            continue;
        };
        main.push(cohort, finite(post - pre)?);
        if let Some(early_pre) = mean(&periods.early_pre)? {
            placebo.push(cohort, finite(pre - early_pre)?);
        }
    }

    let alpha = 1.0 - f64::from(experiment.confidence_bps) / 10_000.0;
    let pre_trends = if main.same_sizes(&placebo) {
        placebo.estimate(alpha)?
    } else {
        None
    };
    let effect = main
        .estimate(alpha)?
        .ok_or_else(|| invalid("each cohort needs a paired pre/post unit"))?;
    let mut warnings = BTreeSet::from([Warning::UnmeasuredConfounding]);
    if effect.treated_units.min(effect.control_units) < 10 {
        warnings.insert(Warning::SmallSample);
    }
    if excluded > 0 {
        warnings.insert(Warning::IncompletePanel);
    }
    if effect.inference.is_none() {
        warnings.insert(Warning::InferenceUnavailable);
    }
    match pre_trends
        .as_ref()
        .and_then(|estimate| estimate.inference.as_ref())
    {
        Some(inference) if inference.two_sided_p_value < alpha => {
            warnings.insert(Warning::PreTrendsDiffer);
        }
        None => {
            warnings.insert(Warning::PreTrendsUnavailable);
        }
        Some(_) => (),
    }

    let admitted: Vec<_> = known.into_values().collect();
    let evidence = DifferenceInDifferences {
        effect,
        pre_trends,
        excluded_units: excluded,
        warnings,
    };
    receipt(
        b"norn.intelligence.did.v1\0",
        snapshot,
        &(experiment, admitted),
        evidence,
    )
}

fn known_outcomes<'a>(
    experiment: &Experiment,
    observations: &'a [Observation],
    interval: std::ops::Range<i64>,
) -> Result<KnownOutcomes<'a>, IntelligenceError> {
    let mut revisions = BTreeSet::new();
    let mut known = KnownOutcomes::new();
    for observation in observations {
        if observation.observed_at_ms > experiment.observed_through_ms
            || observation.recorded_at_ms > experiment.as_of_ms
            || !interval.contains(&observation.observed_at_ms)
        {
            continue;
        }
        let unit = observation.unit_id.as_str();
        if !experiment.cohorts.contains_key(unit)
            || observation.recorded_at_ms < observation.observed_at_ms
        {
            return Err(invalid(
                "observation is outside the declared cohort or recorded before occurrence",
            ));
        }
        let key = (unit, observation.observed_at_ms);
        if !revisions.insert((key, observation.recorded_at_ms)) {
            return Err(invalid("duplicate unit observation revision"));
        }
        finite(observation.outcome)?;
        let current = known.entry(key).or_insert(observation);
        if current.recorded_at_ms < observation.recorded_at_ms {
            *current = observation;
        }
    }
    Ok(known)
}

#[derive(Default)]
struct Periods {
    early_pre: Vec<f64>,
    pre: Vec<f64>,
    post: Vec<f64>,
}

#[derive(Default)]
struct Changes {
    treated: Vec<f64>,
    control: Vec<f64>,
}

impl Changes {
    fn push(&mut self, cohort: Cohort, change: f64) {
        match cohort {
            Cohort::Treated => self.treated.push(change),
            Cohort::Control => self.control.push(change),
        }
    }

    fn same_sizes(&self, other: &Self) -> bool {
        self.treated.len() == other.treated.len() && self.control.len() == other.control.len()
    }

    fn estimate(&self, alpha: f64) -> Result<Option<Estimate>, IntelligenceError> {
        let (Some(treated), Some(control)) = (mean(&self.treated)?, mean(&self.control)?) else {
            return Ok(None);
        };
        let effect = finite(treated - control)?;
        let inference = welch(
            effect,
            &self.treated,
            treated,
            &self.control,
            control,
            alpha,
        )?;
        Ok(Some(Estimate {
            treatment_effect: effect,
            treated_units: self.treated.len(),
            control_units: self.control.len(),
            inference,
        }))
    }
}

fn mean(values: &[f64]) -> Result<Option<f64>, IntelligenceError> {
    if values.is_empty() {
        return Ok(None);
    }
    let n = count(values.len())?;
    let (mut sum, mut correction) = (0.0_f64, 0.0);
    for term in values.iter().map(|value| value / n) {
        let next = sum + term;
        correction += if sum.abs() >= term.abs() {
            (sum - next) + term
        } else {
            (term - next) + sum
        };
        sum = next;
    }
    finite(sum + correction).map(Some)
}

fn welch(
    effect: f64,
    treated: &[f64],
    treated_mean: f64,
    control: &[f64],
    control_mean: f64,
    alpha: f64,
) -> Result<Option<Inference>, IntelligenceError> {
    if treated.len().min(control.len()) < 2 {
        return Ok(None);
    }
    let n_t = count(treated.len())?;
    let n_c = count(control.len())?;
    let component = |values: &[f64], mean: f64, n: f64| {
        finite(
            values
                .iter()
                .map(|value| ((value - mean) / n.sqrt() / (n - 1.0).sqrt()).powi(2))
                .sum(),
        )
    };
    let v_t = component(treated, treated_mean, n_t)?;
    let v_c = component(control, control_mean, n_c)?;
    let variance = finite(v_t + v_c)?;
    if variance <= 0.0 {
        return Ok(None);
    }
    let degrees_of_freedom = finite(
        1.0 / ((v_t / variance).powi(2) / (n_t - 1.0) + (v_c / variance).powi(2) / (n_c - 1.0)),
    )?;
    let student =
        StudentsT::new(0.0, 1.0, degrees_of_freedom).map_err(|error| invalid(error.to_string()))?;
    let standard_error = variance.sqrt();
    let t_statistic = finite(effect / standard_error)?;
    let two_sided_p_value = finite((2.0 * student.sf(t_statistic.abs())).min(1.0))?;
    let margin = finite(student.inverse_cdf(1.0 - alpha / 2.0) * standard_error)?;
    Ok(Some(Inference {
        standard_error,
        degrees_of_freedom,
        t_statistic,
        two_sided_p_value,
        confidence_interval: (finite(effect - margin)?, finite(effect + margin)?),
    }))
}
