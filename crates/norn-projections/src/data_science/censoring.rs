//! Observation bounds (censoring & truncation) and lifecycle survival models
//! (#20, #207).
//!
//! Provides domain-agnostic observation-bound declarations
//! ([`ObservationBoundsSpec`]), Kaplan-Meier survival & Nelson-Aalen
//! cumulative hazard estimation with Greenwood variance and confidence bands
//! ([`kaplan_meier`], backed by `survival::surv_analysis::survfitkm`), and
//! Weibull AFT/MLE survival estimation ([`fit_weibull_survival`], backed by
//! `survival::regression::survreg_fit` and `statrs`) derived from entity
//! lifecycle durations.
//!
//! Ring 0 — pure, deterministic, zero IO, `wasm32-unknown-unknown` compatible.

use std::collections::BTreeMap;
use std::fmt;

use ndarray::Array2;
use norn_ir::JsonValue;
use statrs::distribution::{Continuous, ContinuousCDF, Normal, Weibull};
use survival::regression::{SurvregControl, SurvregData, SurvregDistribution, survreg_fit};
use survival::surv_analysis::{SurvfitKMData, SurvfitKMOptions, survfitkm};

use super::{ln_gamma, normalize_float, usize_to_f64};

const TIME_TIE_TOL: f64 = 1e-12;
const DEFAULT_CONFIDENCE_LEVEL: f64 = 0.95;

/// Declarative observation-bound specification attached to an ontology metric or
/// lifecycle measurement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationBoundsSpec {
    /// Target entity type name (for example, `"commerce.Invoice"` or `"retail.DailySales"`).
    pub entity_type: String,
    /// Metric or duration field governed by these observation bounds.
    pub metric_field: String,
    /// Optional predicate indicating right-censoring (for example, `"stock_end == 0"` or `"status == 'open'"`).
    pub right_censored_when: Option<String>,
    /// Optional predicate indicating left-censoring / detection floor (for example, `"assay_value <= lod"`).
    pub left_censored_when: Option<String>,
    /// Optional lower-bound field for interval-censored audit observations (for example, `"previous_audit_at"`).
    pub interval_from: Option<String>,
}

impl ObservationBoundsSpec {
    /// Validate that the specification identifies a non-empty entity/field pair
    /// and declares at least one censoring or interval-bound predicate.
    pub fn validate(&self) -> Result<(), CensoringError> {
        if self.entity_type.trim().is_empty() {
            return Err(CensoringError::InvalidBoundsSpec(
                "entity_type must not be empty",
            ));
        }
        if self.metric_field.trim().is_empty() {
            return Err(CensoringError::InvalidBoundsSpec(
                "metric_field must not be empty",
            ));
        }
        let has_bound = [
            self.right_censored_when.as_deref(),
            self.left_censored_when.as_deref(),
            self.interval_from.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|pred| !pred.trim().is_empty());
        if !has_bound {
            return Err(CensoringError::InvalidBoundsSpec(
                "at least one of right_censored_when, left_censored_when, or interval_from must be non-empty",
            ));
        }
        Ok(())
    }

    /// Serialize this observation-bound specification into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert(
            "entityType".to_owned(),
            JsonValue::String(self.entity_type.clone()),
        );
        obj.insert(
            "metricField".to_owned(),
            JsonValue::String(self.metric_field.clone()),
        );
        obj.insert(
            "rightCensoredWhen".to_owned(),
            self.right_censored_when
                .as_ref()
                .map_or(JsonValue::Null, |v| JsonValue::String(v.clone())),
        );
        obj.insert(
            "leftCensoredWhen".to_owned(),
            self.left_censored_when
                .as_ref()
                .map_or(JsonValue::Null, |v| JsonValue::String(v.clone())),
        );
        obj.insert(
            "intervalFrom".to_owned(),
            self.interval_from
                .as_ref()
                .map_or(JsonValue::Null, |v| JsonValue::String(v.clone())),
        );
        JsonValue::Object(obj)
    }
}

/// Single time-to-event or bounded metric observation.
#[derive(Debug, Clone, PartialEq)]
pub struct CensoredObservation {
    /// Stable entity or observation identifier.
    pub id: String,
    /// Observed duration or censoring time (`>= 0.0`).
    pub duration: f64,
    /// `true` when the terminal event was observed; `false` when right-censored.
    pub event_observed: bool,
    /// Optional lower observation bound (left truncation or interval lower edge).
    pub left_bound: Option<f64>,
    /// Optional upper observation bound (interval upper edge or censoring cap).
    pub right_bound: Option<f64>,
}

/// Lifecycle transition span used to derive right-censored survival observations
/// (for example, `open -> paid`, `ordered -> delivered`, `hired -> exited`).
#[derive(Debug, Clone, PartialEq)]
pub struct LifecycleDurationRecord {
    /// Entity instance identifier.
    pub entity_id: String,
    /// Timestamp when the entity entered the initial lifecycle state.
    pub started_at: f64,
    /// Optional timestamp when the entity reached the terminal lifecycle state.
    pub ended_at: Option<f64>,
    /// Observation cutoff (`as-of` knowledge/evaluation boundary).
    pub observation_cutoff: f64,
}

/// Errors produced during observation-bound validation or survival estimation.
#[derive(Debug, Clone, PartialEq)]
pub enum CensoringError {
    /// Observation slice was empty.
    EmptyObservations,
    /// At least one observed terminal event is required for parametric MLE.
    NoObservedEvents,
    /// Observation duration was non-finite or violated domain positivity.
    InvalidDuration {
        /// Identifier of the offending observation.
        id: String,
        /// Provided duration value.
        duration: f64,
    },
    /// Optional left/right observation bounds were non-finite or inverted.
    InvalidBounds {
        /// Identifier of the offending observation.
        id: String,
        /// Lower bound value.
        left: f64,
        /// Upper bound value.
        right: f64,
    },
    /// Confidence level fell outside `(0.0, 1.0)`.
    InvalidConfidenceLevel {
        /// Offending confidence level.
        confidence: f64,
    },
    /// Observation-bound specification was incomplete or malformed.
    InvalidBoundsSpec(&'static str),
    /// Parametric Weibull MLE could not converge on degenerate inputs.
    NonConvergentWeibull,
}

impl fmt::Display for CensoringError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyObservations => {
                write!(f, "survival estimation requires at least one observation")
            }
            Self::NoObservedEvents => write!(
                f,
                "parametric survival estimation requires at least one observed event"
            ),
            Self::InvalidDuration { id, duration } => {
                write!(f, "observation `{id}` has invalid duration {duration}")
            }
            Self::InvalidBounds { id, left, right } => {
                write!(f, "observation `{id}` has invalid bounds [{left}, {right}]")
            }
            Self::InvalidConfidenceLevel { confidence } => {
                write!(f, "confidence level must lie in (0, 1), got {confidence}")
            }
            Self::InvalidBoundsSpec(msg) => write!(f, "invalid observation bounds spec: {msg}"),
            Self::NonConvergentWeibull => write!(f, "Weibull MLE failed to converge"),
        }
    }
}

impl std::error::Error for CensoringError {}

/// Single distinct event-time point on a Kaplan-Meier survival curve.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SurvivalPoint {
    /// Distinct observed event time `t_i`.
    pub time: f64,
    /// Number of subjects still at risk immediately before `t_i` (`n_i`).
    pub at_risk: usize,
    /// Number of observed events at `t_i` (`d_i`).
    pub events: usize,
    /// Number of right-censored subjects at `t_i` (`c_i`).
    pub censored: usize,
    /// Discrete hazard estimate `h_i = d_i / n_i`.
    pub hazard: f64,
    /// Nelson-Aalen cumulative hazard `H(t_i) = sum_{j <= i} d_j / n_j`.
    pub cumulative_hazard: f64,
    /// Kaplan-Meier product-limit survival probability `S(t_i)`.
    pub survival: f64,
    /// Greenwood asymptotic variance `Var(S(t_i))`.
    pub greenwood_variance: f64,
    /// Greenwood standard error `sqrt(Var(S(t_i)))`.
    pub std_error: f64,
    /// Lower confidence bound clamped to `[0.0, 1.0]`.
    pub lower_ci: f64,
    /// Upper confidence bound clamped to `[0.0, 1.0]`.
    pub upper_ci: f64,
}

/// Non-parametric Kaplan-Meier survival and hazard curve.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SurvivalCurve {
    /// Ordered event-time jump points.
    pub points: Vec<SurvivalPoint>,
    /// Total observations included.
    pub total_observations: usize,
    /// Total observed events.
    pub total_events: usize,
    /// Total right-censored observations.
    pub total_censored: usize,
    /// Two-sided confidence level used for confidence bands.
    pub confidence_level: f64,
    /// Earliest event time where `S(t) <= 0.5`, if attained.
    pub median_survival: Option<f64>,
    /// Restricted mean survival time (area under `S(t)` over `[0, max_time]`).
    pub restricted_mean_survival: f64,
}

impl SurvivalCurve {
    /// Evaluate the right-continuous step function `S(time)`.
    #[must_use]
    pub fn survival_at(&self, time: f64) -> f64 {
        let mut s = 1.0_f64;
        for pt in &self.points {
            if pt.time <= time + TIME_TIE_TOL {
                s = pt.survival;
            } else {
                break;
            }
        }
        s
    }
}

/// Parametric Weibull AFT / MLE survival model fit (`S(t) = exp(-(t / scale)^shape)`).
#[derive(Debug, Clone, PartialEq)]
pub struct WeibullSurvivalFit {
    /// Weibull shape parameter `k > 0` (`k < 1` infant mortality, `k = 1` exponential, `k > 1` wear-out).
    pub shape: f64,
    /// Weibull scale parameter `lambda > 0`.
    pub scale: f64,
    /// Accelerated Failure Time location parameter `mu = ln(scale)`.
    pub aft_location: f64,
    /// Accelerated Failure Time scale parameter `sigma = 1 / shape`.
    pub aft_scale: f64,
    /// Maximized right-censored log-likelihood.
    pub log_likelihood: f64,
    /// Parametric median survival time `scale * (ln 2)^(1 / shape)`.
    pub median_survival: f64,
    /// Parametric expected survival time `scale * Gamma(1 + 1 / shape)`.
    pub mean_survival: f64,
    /// Count of observed events used in the fit.
    pub events_used: usize,
    /// Count of right-censored observations used in the fit.
    pub censored_used: usize,
}

impl WeibullSurvivalFit {
    /// Evaluate survival probability `S(t) = exp(-(t / scale)^shape)` for `t >= 0`.
    #[must_use]
    pub fn survival_at(&self, time: f64) -> f64 {
        if !time.is_finite() || time <= 0.0 {
            return 1.0;
        }
        Weibull::new(self.shape, self.scale).map_or_else(
            |_| normalize_float((-(time / self.scale).powf(self.shape)).exp()),
            |dist| normalize_float(dist.sf(time)),
        )
    }

    /// Evaluate instantaneous hazard rate `h(t) = (shape / scale) * (t / scale)^(shape - 1)`.
    #[must_use]
    pub fn hazard_at(&self, time: f64) -> f64 {
        if !time.is_finite() || time <= 0.0 {
            return 0.0;
        }
        Weibull::new(self.shape, self.scale).map_or_else(
            |_| {
                normalize_float(
                    (self.shape / self.scale) * (time / self.scale).powf(self.shape - 1.0),
                )
            },
            |dist| {
                let sf = dist.sf(time);
                if sf <= TIME_TIE_TOL {
                    normalize_float(
                        (self.shape / self.scale) * (time / self.scale).powf(self.shape - 1.0),
                    )
                } else {
                    normalize_float(dist.pdf(time) / sf)
                }
            },
        )
    }

    /// Evaluate event-time quantile `t_p` satisfying `1 - S(t_p) = probability` for `probability in (0, 1)`.
    #[must_use]
    pub fn quantile(&self, probability: f64) -> f64 {
        if !probability.is_finite() || probability <= 0.0 {
            return 0.0;
        }
        if probability >= 1.0 {
            return f64::INFINITY;
        }
        Weibull::new(self.shape, self.scale).map_or_else(
            |_| normalize_float(self.scale * (-(1.0 - probability).ln()).powf(1.0 / self.shape)),
            |dist| normalize_float(dist.inverse_cdf(probability)),
        )
    }
}

/// Derive right-censored [`CensoredObservation`] records from lifecycle
/// transitions observed as of each record's `observation_cutoff`.
pub fn derive_lifecycle_observations(
    records: &[LifecycleDurationRecord],
) -> Result<Vec<CensoredObservation>, CensoringError> {
    if records.is_empty() {
        return Err(CensoringError::EmptyObservations);
    }
    let mut out = Vec::with_capacity(records.len());
    for rec in records {
        if !rec.started_at.is_finite() || !rec.observation_cutoff.is_finite() {
            return Err(CensoringError::InvalidDuration {
                id: rec.entity_id.clone(),
                duration: rec.observation_cutoff - rec.started_at,
            });
        }
        if rec.observation_cutoff < rec.started_at {
            return Err(CensoringError::InvalidDuration {
                id: rec.entity_id.clone(),
                duration: rec.observation_cutoff - rec.started_at,
            });
        }
        match rec.ended_at {
            Some(end) if end.is_finite() && end <= rec.observation_cutoff => {
                let dur = end - rec.started_at;
                if dur < 0.0 {
                    return Err(CensoringError::InvalidDuration {
                        id: rec.entity_id.clone(),
                        duration: dur,
                    });
                }
                out.push(CensoredObservation {
                    id: rec.entity_id.clone(),
                    duration: normalize_float(dur),
                    event_observed: true,
                    left_bound: None,
                    right_bound: None,
                });
            }
            Some(end) if !end.is_finite() => {
                return Err(CensoringError::InvalidDuration {
                    id: rec.entity_id.clone(),
                    duration: end,
                });
            }
            _ => {
                let dur = normalize_float(rec.observation_cutoff - rec.started_at);
                out.push(CensoredObservation {
                    id: rec.entity_id.clone(),
                    duration: dur,
                    event_observed: false,
                    left_bound: Some(dur),
                    right_bound: None,
                });
            }
        }
    }
    Ok(out)
}

/// Compute the exact Kaplan-Meier survival curve with 95% Greenwood confidence bands.
pub fn kaplan_meier(observations: &[CensoredObservation]) -> Result<SurvivalCurve, CensoringError> {
    kaplan_meier_with_confidence(observations, DEFAULT_CONFIDENCE_LEVEL)
}

/// Compute the exact Kaplan-Meier survival curve with Greenwood variance and
/// two-sided confidence bands at `confidence_level` in `(0.0, 1.0)` via
/// `survival::surv_analysis::survfitkm`.
pub fn kaplan_meier_with_confidence(
    observations: &[CensoredObservation],
    confidence_level: f64,
) -> Result<SurvivalCurve, CensoringError> {
    if observations.is_empty() {
        return Err(CensoringError::EmptyObservations);
    }
    if !confidence_level.is_finite() || confidence_level <= 0.0 || confidence_level >= 1.0 {
        return Err(CensoringError::InvalidConfidenceLevel {
            confidence: confidence_level,
        });
    }
    validate_observations(observations, false)?;

    let mut sorted: Vec<&CensoredObservation> = observations.iter().collect();
    sorted.sort_by(|a, b| {
        a.duration
            .total_cmp(&b.duration)
            .then_with(|| b.event_observed.cmp(&a.event_observed))
            .then_with(|| a.id.cmp(&b.id))
    });

    let times: Vec<f64> = sorted.iter().map(|o| o.duration).collect();
    let statuses: Vec<i32> = sorted.iter().map(|o| i32::from(o.event_observed)).collect();
    let km_data = SurvfitKMData::right_censored(times, statuses).map_err(|_err| {
        CensoringError::InvalidBoundsSpec("invalid survival observations for Kaplan-Meier")
    })?;
    let options = SurvfitKMOptions {
        se_fit: true,
        conf_int: confidence_level,
        ..SurvfitKMOptions::default()
    };
    let fit = survfitkm(&km_data, &options).map_err(|_err| {
        CensoringError::InvalidBoundsSpec("Kaplan-Meier estimation failed on supplied observations")
    })?;

    let z = Normal::standard().inverse_cdf(0.5 + 0.5 * confidence_level);
    let total_observations = sorted.len();
    let total_events = sorted.iter().filter(|o| o.event_observed).count();
    let total_censored = total_observations.saturating_sub(total_events);
    let (points, median_survival, rmst) = extract_survival_points(&fit, z);

    Ok(SurvivalCurve {
        points,
        total_observations,
        total_events,
        total_censored,
        confidence_level,
        median_survival,
        restricted_mean_survival: normalize_float(rmst),
    })
}

fn extract_survival_points(
    fit: &survival::surv_analysis::SurvfitKMResult,
    z: f64,
) -> (Vec<SurvivalPoint>, Option<f64>, f64) {
    let mut points = Vec::new();
    let mut median_survival = None;
    let mut rmst = 0.0_f64;
    let mut prev_time = 0.0_f64;
    let mut prev_surv = 1.0_f64;

    for idx in 0..fit.time.len() {
        let t = fit.time.get(idx).copied().unwrap_or(0.0);
        let n_risk_f = fit.n_risk.get(idx).copied().unwrap_or(0.0);
        let n_event_f = fit.n_event.get(idx).copied().unwrap_or(0.0);
        let n_censor_f = fit.n_censor.get(idx).copied().unwrap_or(0.0);
        let surv = fit.surv.get(idx).copied().unwrap_or(prev_surv);
        let cum_hazard = fit.cumhaz.get(idx).copied().unwrap_or(0.0);

        rmst += prev_surv * (t - prev_time);
        prev_time = t;
        prev_surv = surv;

        let events = f64_to_usize_rounded(n_event_f);
        if events > 0 {
            let at_risk = f64_to_usize_rounded(n_risk_f);
            let censored = f64_to_usize_rounded(n_censor_f);
            let hazard = if n_risk_f > 0.0 {
                n_event_f / n_risk_f
            } else {
                0.0
            };
            let log_se = fit
                .std_err
                .as_ref()
                .and_then(|errs| errs.get(idx).copied())
                .unwrap_or(0.0);
            let greenwood_variance = if surv <= TIME_TIE_TOL || !log_se.is_finite() {
                0.0
            } else if fit.logse {
                let se_surv = surv * log_se;
                se_surv * se_surv
            } else {
                log_se * log_se
            };
            let std_error = greenwood_variance.sqrt();
            let lower_ci = (surv - z * std_error).clamp(0.0, 1.0);
            let upper_ci = (surv + z * std_error).clamp(0.0, 1.0);
            if median_survival.is_none() && surv <= 0.5 + TIME_TIE_TOL {
                median_survival = Some(normalize_float(t));
            }
            points.push(SurvivalPoint {
                time: normalize_float(t),
                at_risk,
                events,
                censored,
                hazard: normalize_float(hazard),
                cumulative_hazard: normalize_float(cum_hazard),
                survival: normalize_float(surv),
                greenwood_variance: normalize_float(greenwood_variance),
                std_error: normalize_float(std_error),
                lower_ci: normalize_float(lower_ci),
                upper_ci: normalize_float(upper_ci),
            });
        }
    }

    (points, median_survival, rmst)
}

/// Fit a right-censored Weibull AFT / MLE survival model via
/// `survival::regression::survreg_fit`.
pub fn fit_weibull_survival(
    observations: &[CensoredObservation],
) -> Result<WeibullSurvivalFit, CensoringError> {
    if observations.is_empty() {
        return Err(CensoringError::EmptyObservations);
    }
    validate_observations(observations, true)?;

    let events_used = observations.iter().filter(|o| o.event_observed).count();
    if events_used == 0 {
        return Err(CensoringError::NoObservedEvents);
    }
    let censored_used = observations.len().saturating_sub(events_used);
    let d_f = usize_to_f64(events_used);

    let min_ln = observations
        .iter()
        .map(|o| o.duration.ln())
        .fold(f64::INFINITY, f64::min);
    let max_ln = observations
        .iter()
        .map(|o| o.duration.ln())
        .fold(f64::NEG_INFINITY, f64::max);

    let (shape, scale, log_likelihood) = if (max_ln - min_ln).abs() <= TIME_TIE_TOL {
        let constant_dur = observations.first().map_or(1.0, |o| o.duration);
        let scale = constant_dur * usize_to_f64(observations.len()) / d_f;
        let ll = -d_f * scale.ln() - d_f;
        (1.0, scale, ll)
    } else {
        let times: Vec<f64> = observations.iter().map(|o| o.duration).collect();
        let statuses: Vec<i32> = observations
            .iter()
            .map(|o| i32::from(o.event_observed))
            .collect();
        let design = Array2::ones((observations.len(), 1));
        let data = SurvregData::try_new(times, statuses, design, None, None, None, None, None)
            .map_err(|_err| CensoringError::NonConvergentWeibull)?;
        let dist = SurvregDistribution::from_name("weibull", None)
            .map_err(|_err| CensoringError::NonConvergentWeibull)?;
        let control = SurvregControl::default();
        let fit = survreg_fit(&data, &dist, None, 0.0, &control, false)
            .map_err(|_err| CensoringError::NonConvergentWeibull)?;
        if !fit.converged {
            return Err(CensoringError::NonConvergentWeibull);
        }
        let aft_location = fit
            .coefficients
            .first()
            .copied()
            .ok_or(CensoringError::NonConvergentWeibull)?;
        let aft_scale = fit
            .scale
            .first()
            .copied()
            .ok_or(CensoringError::NonConvergentWeibull)?;
        if !aft_location.is_finite() || !aft_scale.is_finite() || aft_scale <= 0.0 {
            return Err(CensoringError::NonConvergentWeibull);
        }
        let shape = 1.0 / aft_scale;
        let scale = aft_location.exp();
        if !shape.is_finite() || shape <= 0.0 || !scale.is_finite() || scale <= 0.0 {
            return Err(CensoringError::NonConvergentWeibull);
        }
        (shape, scale, fit.log_likelihood)
    };

    let median_survival = scale * 2.0_f64.ln().powf(1.0 / shape);
    let mean_survival = scale * ln_gamma(1.0 + 1.0 / shape).exp();

    Ok(WeibullSurvivalFit {
        shape: normalize_float(shape),
        scale: normalize_float(scale),
        aft_location: normalize_float(scale.ln()),
        aft_scale: normalize_float(1.0 / shape),
        log_likelihood: normalize_float(log_likelihood),
        median_survival: normalize_float(median_survival),
        mean_survival: normalize_float(mean_survival),
        events_used,
        censored_used,
    })
}

fn f64_to_usize_rounded(value: f64) -> usize {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    let rounded = value.round();
    let mut lo = 0_usize;
    let mut hi = 1_usize;
    while usize_to_f64(hi) < rounded && hi < usize::MAX / 2 {
        hi = hi.saturating_mul(2);
    }
    while lo < hi {
        let mid = lo.saturating_add(hi.saturating_sub(lo).checked_div(2).unwrap_or(0));
        if usize_to_f64(mid) < rounded {
            lo = mid.saturating_add(1);
        } else {
            hi = mid;
        }
    }
    lo
}

fn validate_observations(
    observations: &[CensoredObservation],
    require_strictly_positive: bool,
) -> Result<(), CensoringError> {
    for obs in observations {
        let invalid_dur = !obs.duration.is_finite()
            || if require_strictly_positive {
                obs.duration <= 0.0
            } else {
                obs.duration < 0.0
            };
        if invalid_dur {
            return Err(CensoringError::InvalidDuration {
                id: obs.id.clone(),
                duration: obs.duration,
            });
        }
        if let (Some(left), Some(right)) = (obs.left_bound, obs.right_bound)
            && (!left.is_finite() || !right.is_finite() || left > right)
        {
            return Err(CensoringError::InvalidBounds {
                id: obs.id.clone(),
                left,
                right,
            });
        }
    }
    Ok(())
}
