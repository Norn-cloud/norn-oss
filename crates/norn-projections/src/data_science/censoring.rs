//! Observation bounds (censoring & truncation) and lifecycle survival models (#20).
//!
//! Provides domain-agnostic observation-bound declarations
//! ([`ObservationBoundsSpec`]), exact Kaplan-Meier survival & Nelson-Aalen
//! cumulative hazard estimation with Greenwood variance and confidence bands
//! ([`kaplan_meier`]), and Weibull AFT/MLE survival estimation
//! ([`fit_weibull_survival`]) derived from entity lifecycle durations.
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::BTreeMap;
use std::fmt;

use norn_ir::JsonValue;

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
#[derive(Debug, Clone, PartialEq)]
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
#[derive(Debug, Clone, PartialEq)]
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
        let ratio = time / self.scale;
        normalize_float((-ratio.powf(self.shape)).exp())
    }

    /// Evaluate instantaneous hazard rate `h(t) = (shape / scale) * (t / scale)^(shape - 1)`.
    #[must_use]
    pub fn hazard_at(&self, time: f64) -> f64 {
        if !time.is_finite() || time <= 0.0 {
            return 0.0;
        }
        normalize_float((self.shape / self.scale) * (time / self.scale).powf(self.shape - 1.0))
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
        normalize_float(self.scale * (-(1.0 - probability).ln()).powf(1.0 / self.shape))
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
/// two-sided confidence bands at `confidence_level` in `(0.0, 1.0)`.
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

    let z = normal_quantile(0.5 + 0.5 * confidence_level);
    let total_observations = sorted.len();
    let mut at_risk = total_observations;
    let mut survival = 1.0_f64;
    let mut cum_hazard = 0.0_f64;
    let mut greenwood_sum = 0.0_f64;
    let mut total_events = 0_usize;
    let mut total_censored = 0_usize;
    let mut points = Vec::new();
    let mut median_survival = None;

    let mut rmst = 0.0_f64;
    let mut prev_time = 0.0_f64;

    let mut idx = 0_usize;
    while idx < sorted.len() {
        let Some(first) = sorted.get(idx) else {
            break;
        };
        let t = first.duration;
        let mut d = 0_usize;
        let mut c = 0_usize;
        while let Some(obs) = sorted.get(idx) {
            if (obs.duration - t).abs() > TIME_TIE_TOL {
                break;
            }
            if obs.event_observed {
                d = d.saturating_add(1);
            } else {
                c = c.saturating_add(1);
            }
            idx = idx.saturating_add(1);
        }

        rmst += survival * (t - prev_time);
        prev_time = t;
        total_events = total_events.saturating_add(d);
        total_censored = total_censored.saturating_add(c);

        if d > 0 {
            let n_f = super::usize_to_f64(at_risk);
            let d_f = super::usize_to_f64(d);
            let hazard = d_f / n_f;
            cum_hazard += hazard;
            survival *= 1.0 - hazard;
            if at_risk > d {
                greenwood_sum += d_f / (n_f * super::usize_to_f64(at_risk.saturating_sub(d)));
            }
            let greenwood_variance = if survival <= TIME_TIE_TOL {
                0.0
            } else {
                survival * survival * greenwood_sum
            };
            let std_error = greenwood_variance.sqrt();
            let lower_ci = (survival - z * std_error).clamp(0.0, 1.0);
            let upper_ci = (survival + z * std_error).clamp(0.0, 1.0);
            if median_survival.is_none() && survival <= 0.5 + TIME_TIE_TOL {
                median_survival = Some(normalize_float(t));
            }
            points.push(SurvivalPoint {
                time: normalize_float(t),
                at_risk,
                events: d,
                censored: c,
                hazard: normalize_float(hazard),
                cumulative_hazard: normalize_float(cum_hazard),
                survival: normalize_float(survival),
                greenwood_variance: normalize_float(greenwood_variance),
                std_error: normalize_float(std_error),
                lower_ci: normalize_float(lower_ci),
                upper_ci: normalize_float(upper_ci),
            });
        }
        at_risk = at_risk.saturating_sub(d.saturating_add(c));
    }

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

/// Fit a right-censored Weibull AFT / MLE survival model via exact profile
/// log-likelihood root finding on the shape parameter `k`.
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

    // Scale-normalize durations by their geometric mean for overflow-free MLE.
    let mean_ln_all: f64 = observations.iter().map(|o| o.duration.ln()).sum::<f64>()
        / usize_to_f64(observations.len());
    let time_scale = mean_ln_all.exp();
    let scaled_ln: Vec<(f64, bool)> = observations
        .iter()
        .map(|o| ((o.duration / time_scale).ln(), o.event_observed))
        .collect();

    let mean_event_ln: f64 = scaled_ln
        .iter()
        .filter(|&&(_, ev)| ev)
        .map(|&(ln_x, _)| ln_x)
        .sum::<f64>()
        / d_f;

    let min_ln = scaled_ln
        .iter()
        .map(|&(ln_x, _)| ln_x)
        .fold(f64::INFINITY, f64::min);
    let max_ln = scaled_ln
        .iter()
        .map(|&(ln_x, _)| ln_x)
        .fold(f64::NEG_INFINITY, f64::max);

    let shape = if (max_ln - min_ln).abs() <= 1e-12 {
        // Degenerate identical durations: exponential-like finite fallback.
        1.0
    } else {
        solve_weibull_shape(&scaled_ln, mean_event_ln)?
    };

    let sum_xk: f64 = scaled_ln
        .iter()
        .map(|&(ln_x, _)| (shape * ln_x).exp())
        .sum();
    let scale_norm = (sum_xk / d_f).powf(1.0 / shape);
    let scale = time_scale * scale_norm;
    if !scale.is_finite() || scale <= 0.0 {
        return Err(CensoringError::NonConvergentWeibull);
    }

    let mut log_likelihood = d_f * shape.ln() - d_f * shape * scale.ln() - d_f;
    for obs in observations {
        if obs.event_observed {
            log_likelihood += (shape - 1.0) * obs.duration.ln();
        }
    }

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

/// Solve the strictly decreasing profile score equation
/// `g(k) = 1/k + mean_event_ln - (sum x_i^k ln x_i) / (sum x_i^k) = 0`.
fn solve_weibull_shape(
    scaled_ln: &[(f64, bool)],
    mean_event_ln: f64,
) -> Result<f64, CensoringError> {
    let score = |k: f64| -> (f64, f64) {
        let max_exp = scaled_ln
            .iter()
            .map(|&(ln_x, _)| k * ln_x)
            .fold(f64::NEG_INFINITY, f64::max);
        let mut s0 = 0.0_f64;
        let mut s1 = 0.0_f64;
        let mut s2 = 0.0_f64;
        for &(ln_x, _) in scaled_ln {
            let w = (k * ln_x - max_exp).exp();
            s0 += w;
            s1 += w * ln_x;
            s2 += w * ln_x * ln_x;
        }
        let ratio = s1 / s0;
        let g = (1.0 / k) + mean_event_ln - ratio;
        let var_ln = (s2 / s0) - ratio * ratio;
        let dg = -(1.0 / (k * k)) - var_ln.max(0.0);
        (g, dg)
    };

    let mut lo = 1e-4_f64;
    let mut hi = 1.0_f64;
    while score(hi).0 > 0.0 && hi < 1e4 {
        lo = hi;
        hi *= 2.0;
    }
    while score(lo).0 < 0.0 && lo > 1e-8 {
        hi = lo;
        lo *= 0.5;
    }

    let (g_lo, _) = score(lo);
    let (g_hi, _) = score(hi);
    if !g_lo.is_finite() || !g_hi.is_finite() || g_lo < 0.0 || g_hi > 0.0 {
        return Err(CensoringError::NonConvergentWeibull);
    }

    let mut k = f64::midpoint(lo, hi);
    for _ in 0..80 {
        let (g, dg) = score(k);
        if g.abs() <= 1e-12 || (hi - lo) <= 1e-12 * k.max(1.0) {
            return Ok(k);
        }
        if g > 0.0 {
            lo = k;
        } else {
            hi = k;
        }
        let newton = if dg.abs() > 1e-15 { k - g / dg } else { k };
        if newton > lo && newton < hi && newton.is_finite() {
            k = newton;
        } else {
            k = f64::midpoint(lo, hi);
        }
    }
    Ok(k)
}

/// Acklam's rational approximation to the standard normal inverse CDF `Phi^{-1}(p)`,
/// accurate to `< 1.15e-9` across `(0, 1)`.
fn normal_quantile(p: f64) -> f64 {
    const A: [f64; 6] = [
        -3.969_683_028_665_376e1,
        2.209_460_984_245_205e2,
        -2.759_285_104_469_687e2,
        1.383_577_518_672_69e2,
        -3.066_479_806_614_716e1,
        2.506_628_277_459_239e0,
    ];
    const B: [f64; 5] = [
        -5.447_609_879_822_406e1,
        1.615_858_368_580_409e2,
        -1.556_989_798_598_866e2,
        6.680_131_188_771_972e1,
        -1.328_068_155_288_572e1,
    ];
    const C: [f64; 6] = [
        -7.784_894_002_430_293e-3,
        -3.223_964_580_411_365e-1,
        -2.400_758_277_161_838e0,
        -2.549_732_539_343_734e0,
        4.374_664_141_464_968e0,
        2.938_163_982_698_783e0,
    ];
    const D: [f64; 4] = [
        7.784_695_709_041_462e-3,
        3.224_671_290_700_398e-1,
        2.445_134_137_142_996e0,
        3.754_408_661_907_416e0,
    ];
    const P_LOW: f64 = 0.02425;
    const P_HIGH: f64 = 1.0 - P_LOW;
    let [a0, a1, a2, a3, a4, a5] = A;
    let [b0, b1, b2, b3, b4] = B;
    let [c0, c1, c2, c3, c4, c5] = C;
    let [d0, d1, d2, d3] = D;

    if p < P_LOW {
        let q = (-2.0 * p.ln()).sqrt();
        (((((c0 * q + c1) * q + c2) * q + c3) * q + c4) * q + c5)
            / ((((d0 * q + d1) * q + d2) * q + d3) * q + 1.0)
    } else if p <= P_HIGH {
        let q = p - 0.5;
        let r = q * q;
        (((((a0 * r + a1) * r + a2) * r + a3) * r + a4) * r + a5) * q
            / (((((b0 * r + b1) * r + b2) * r + b3) * r + b4) * r + 1.0)
    } else {
        let q = (-2.0 * (1.0 - p).ln()).sqrt();
        -(((((c0 * q + c1) * q + c2) * q + c3) * q + c4) * q + c5)
            / ((((d0 * q + d1) * q + d2) * q + d3) * q + 1.0)
    }
}
