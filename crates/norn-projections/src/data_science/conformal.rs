//! Split Conformal Calibration, Adaptive Conformal Inference (`ACI`),
//! Page-Hinkley drift/changepoint detection, and standardized residual anomaly
//! detection (#20).
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::fmt;

use super::{ceil_rank, normalize_float, usize_to_f64};

const MAD_CONSISTENCY_SCALE: f64 = 1.4826;

/// Errors produced by conformal calibration or drift/anomaly detectors.
#[derive(Debug, Clone, PartialEq)]
pub enum ConformalError {
    /// Calibration set was empty.
    EmptyCalibrationSet,
    /// Target miscoverage rate `alpha` fell outside `(0.0, 1.0)`.
    InvalidAlpha {
        /// Offending `alpha` value.
        alpha: f64,
    },
    /// ACI learning rate `gamma` was non-finite or `<= 0.0`.
    InvalidStepSize {
        /// Offending `gamma` value.
        gamma: f64,
    },
    /// Input vectors had mismatched lengths.
    LengthMismatch {
        /// Length of actual values.
        actual_len: usize,
        /// Length of predicted values.
        predicted_len: usize,
    },
    /// Non-finite numeric input was supplied.
    NonFiniteInput(&'static str),
    /// Drift or anomaly detector configuration was invalid.
    InvalidDetectorConfig(&'static str),
}

impl fmt::Display for ConformalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyCalibrationSet => {
                write!(f, "conformal calibration requires at least one residual")
            }
            Self::InvalidAlpha { alpha } => {
                write!(f, "miscoverage alpha must lie in (0, 1), got {alpha}")
            }
            Self::InvalidStepSize { gamma } => {
                write!(f, "ACI step size gamma must be finite and > 0, got {gamma}")
            }
            Self::LengthMismatch {
                actual_len,
                predicted_len,
            } => write!(
                f,
                "actual length ({actual_len}) != predicted length ({predicted_len})"
            ),
            Self::NonFiniteInput(field) => write!(f, "non-finite input in `{field}`"),
            Self::InvalidDetectorConfig(msg) => write!(f, "invalid detector config: {msg}"),
        }
    }
}

impl std::error::Error for ConformalError {}

/// Symmetric conformal prediction interval `[lower, upper]` centered at `point_forecast`.
#[derive(Debug, Clone, PartialEq)]
pub struct ConformalInterval {
    /// Center point forecast.
    pub point_forecast: f64,
    /// Lower interval endpoint (`point_forecast - radius`).
    pub lower: f64,
    /// Upper interval endpoint (`point_forecast + radius`).
    pub upper: f64,
    /// Effective miscoverage level `alpha` governing this interval.
    pub alpha: f64,
    /// Nonconformity half-width radius `q_hat`.
    pub radius: f64,
}

impl ConformalInterval {
    /// Returns `true` when `actual` lies inside `[lower, upper]`.
    #[must_use]
    pub fn contains(&self, actual: f64) -> bool {
        actual.is_finite() && actual >= self.lower - 1e-12 && actual <= self.upper + 1e-12
    }
}

/// Finite-sample Split Conformal Calibrator using exact quantile rank
/// `ceil((n + 1)(1 - alpha)) / n` over bitemporal out-of-sample residuals.
#[derive(Debug, Clone, PartialEq)]
pub struct SplitConformalCalibrator {
    /// Target miscoverage rate `alpha in (0, 1)`.
    pub alpha: f64,
    /// Exact finite-sample quantile level `min(ceil((n + 1)(1 - alpha)) / n, 1.0)`.
    pub quantile_level: f64,
    /// 1-based order-statistic rank selected from sorted absolute residuals.
    pub quantile_rank: usize,
    /// `true` when `ceil((n + 1)(1 - alpha)) <= n`, achieving the exact
    /// finite-sample `(1 - alpha)` coverage guarantee with finite radius.
    pub finite_sample_guaranteed: bool,
    /// Calibrated half-width radius `q_hat`.
    pub radius: f64,
    /// Calibration sample size `n`.
    pub calibration_size: usize,
    sorted_scores: Vec<f64>,
}

impl SplitConformalCalibrator {
    /// Build a split conformal calibrator from signed out-of-sample residuals
    /// (`actual - predicted`).
    pub fn from_residuals(residuals: &[f64], alpha: f64) -> Result<Self, ConformalError> {
        if residuals.is_empty() {
            return Err(ConformalError::EmptyCalibrationSet);
        }
        if !alpha.is_finite() || alpha <= 0.0 || alpha >= 1.0 {
            return Err(ConformalError::InvalidAlpha { alpha });
        }
        let mut sorted_scores = Vec::with_capacity(residuals.len());
        for &r in residuals {
            if !r.is_finite() {
                return Err(ConformalError::NonFiniteInput("residuals"));
            }
            sorted_scores.push(normalize_float(r.abs()));
        }
        sorted_scores.sort_by(f64::total_cmp);

        let n = sorted_scores.len();
        let target = usize_to_f64(n.saturating_add(1)) * (1.0 - alpha);
        let raw_rank = ceil_rank(target, n);
        let finite_sample_guaranteed = raw_rank <= n;
        let quantile_rank = raw_rank.min(n);
        let quantile_level = (usize_to_f64(quantile_rank) / usize_to_f64(n)).min(1.0);
        let radius = sorted_scores
            .get(quantile_rank.saturating_sub(1))
            .copied()
            .unwrap_or(0.0);

        Ok(Self {
            alpha,
            quantile_level: normalize_float(quantile_level),
            quantile_rank,
            finite_sample_guaranteed,
            radius: normalize_float(radius),
            calibration_size: n,
            sorted_scores,
        })
    }

    /// Build a split conformal calibrator from paired `(actuals, predicted)`
    /// bitemporal evaluation receipts.
    pub fn from_pairs(
        actuals: &[f64],
        predicted: &[f64],
        alpha: f64,
    ) -> Result<Self, ConformalError> {
        if actuals.len() != predicted.len() {
            return Err(ConformalError::LengthMismatch {
                actual_len: actuals.len(),
                predicted_len: predicted.len(),
            });
        }
        let mut residuals = Vec::with_capacity(actuals.len());
        for (&a, &p) in actuals.iter().zip(predicted.iter()) {
            if !a.is_finite() || !p.is_finite() {
                return Err(ConformalError::NonFiniteInput("actuals/predicted"));
            }
            residuals.push(a - p);
        }
        Self::from_residuals(&residuals, alpha)
    }

    /// Produce a calibrated `(1 - alpha)` prediction interval around `point_forecast`.
    pub fn predict_interval(
        &self,
        point_forecast: f64,
    ) -> Result<ConformalInterval, ConformalError> {
        if !point_forecast.is_finite() {
            return Err(ConformalError::NonFiniteInput("point_forecast"));
        }
        Ok(ConformalInterval {
            point_forecast: normalize_float(point_forecast),
            lower: normalize_float(point_forecast - self.radius),
            upper: normalize_float(point_forecast + self.radius),
            alpha: self.alpha,
            radius: self.radius,
        })
    }

    /// Evaluate empirical coverage of this calibrator on held-out pairs.
    pub fn evaluate_coverage(
        &self,
        actuals: &[f64],
        predicted: &[f64],
    ) -> Result<f64, ConformalError> {
        if actuals.len() != predicted.len() {
            return Err(ConformalError::LengthMismatch {
                actual_len: actuals.len(),
                predicted_len: predicted.len(),
            });
        }
        if actuals.is_empty() {
            return Err(ConformalError::EmptyCalibrationSet);
        }
        let mut covered = 0_usize;
        for (&a, &p) in actuals.iter().zip(predicted.iter()) {
            let iv = self.predict_interval(p)?;
            if iv.contains(a) {
                covered = covered.saturating_add(1);
            }
        }
        Ok(normalize_float(
            usize_to_f64(covered) / usize_to_f64(actuals.len()),
        ))
    }

    /// Read-only access to the sorted absolute calibration residuals.
    #[must_use]
    pub fn sorted_scores(&self) -> &[f64] {
        &self.sorted_scores
    }
}

/// Result of one online Gibbs & Candès ACI update step.
#[derive(Debug, Clone, PartialEq)]
pub struct AciStepOutcome {
    /// Prediction interval issued before observing `actual`.
    pub interval: ConformalInterval,
    /// Whether `actual` fell inside `interval`.
    pub covered: bool,
    /// Binary miscoverage indicator `err_t` (`0.0` if covered, `1.0` if missed).
    pub error_indicator: f64,
    /// Adaptive `alpha_t` used for this step.
    pub alpha_before: f64,
    /// Updated `alpha_{t+1} = alpha_t + gamma * (target_alpha - err_t)`.
    pub alpha_after: f64,
    /// Cumulative online empirical coverage after this step.
    pub empirical_coverage: f64,
}

/// Gibbs & Candès Adaptive Conformal Inference (`ACI`) online state guaranteeing
/// long-run `(1 - target_alpha)` coverage under distribution shift.
#[derive(Debug, Clone, PartialEq)]
pub struct AdaptiveConformalState {
    /// Target long-run miscoverage level `alpha_target in (0, 1)`.
    pub target_alpha: f64,
    /// Current adaptive miscoverage level `alpha_t`.
    pub current_alpha: f64,
    /// Step size `gamma > 0` controlling adaptation speed.
    pub gamma: f64,
    /// Optional sliding window limit for retained recent nonconformity scores.
    pub window_size: Option<usize>,
    /// Total online steps observed.
    pub steps_observed: usize,
    /// Total online steps covered.
    pub covered_count: usize,
    recent_scores: Vec<f64>,
}

impl AdaptiveConformalState {
    /// Initialize ACI from initial bitemporal calibration residuals.
    pub fn new(
        initial_residuals: &[f64],
        target_alpha: f64,
        gamma: f64,
        window_size: Option<usize>,
    ) -> Result<Self, ConformalError> {
        if initial_residuals.is_empty() {
            return Err(ConformalError::EmptyCalibrationSet);
        }
        if !target_alpha.is_finite() || target_alpha <= 0.0 || target_alpha >= 1.0 {
            return Err(ConformalError::InvalidAlpha {
                alpha: target_alpha,
            });
        }
        if !gamma.is_finite() || gamma <= 0.0 {
            return Err(ConformalError::InvalidStepSize { gamma });
        }
        if window_size == Some(0) {
            return Err(ConformalError::InvalidDetectorConfig(
                "ACI window_size must be >= 1 when specified",
            ));
        }
        let mut recent_scores = Vec::with_capacity(initial_residuals.len());
        for &r in initial_residuals {
            if !r.is_finite() {
                return Err(ConformalError::NonFiniteInput("initial_residuals"));
            }
            recent_scores.push(normalize_float(r.abs()));
        }
        if let Some(limit) = window_size
            && recent_scores.len() > limit
        {
            let drop = recent_scores.len().saturating_sub(limit);
            recent_scores.drain(..drop);
        }
        Ok(Self {
            target_alpha,
            current_alpha: target_alpha,
            gamma,
            window_size,
            steps_observed: 0,
            covered_count: 0,
            recent_scores,
        })
    }

    /// Issue the current adaptive prediction interval for `point_forecast`.
    pub fn predict(&self, point_forecast: f64) -> Result<ConformalInterval, ConformalError> {
        if !point_forecast.is_finite() {
            return Err(ConformalError::NonFiniteInput("point_forecast"));
        }
        let radius = self.current_radius();
        let (lower, upper) = if radius.is_infinite() {
            (f64::NEG_INFINITY, f64::INFINITY)
        } else {
            (
                normalize_float(point_forecast - radius),
                normalize_float(point_forecast + radius),
            )
        };
        Ok(ConformalInterval {
            point_forecast: normalize_float(point_forecast),
            lower,
            upper,
            alpha: self.current_alpha,
            radius,
        })
    }

    /// Score a realized observation `actual`, perform the Gibbs & Candès online
    /// `alpha_{t+1} = alpha_t + gamma * (target_alpha - err_t)` update, and
    /// append the realized residual into the adaptive score window.
    pub fn update(
        &mut self,
        point_forecast: f64,
        actual: f64,
    ) -> Result<AciStepOutcome, ConformalError> {
        if !actual.is_finite() {
            return Err(ConformalError::NonFiniteInput("actual"));
        }
        let interval = self.predict(point_forecast)?;
        let covered = if interval.radius.is_infinite() {
            true
        } else {
            interval.contains(actual)
        };
        let error_indicator = if covered { 0.0 } else { 1.0 };
        let alpha_before = self.current_alpha;
        self.current_alpha = alpha_before + self.gamma * (self.target_alpha - error_indicator);

        self.steps_observed = self.steps_observed.saturating_add(1);
        if covered {
            self.covered_count = self.covered_count.saturating_add(1);
        }

        self.recent_scores
            .push(normalize_float((actual - point_forecast).abs()));
        if let Some(limit) = self.window_size
            && self.recent_scores.len() > limit
        {
            let drop = self.recent_scores.len().saturating_sub(limit);
            self.recent_scores.drain(..drop);
        }

        Ok(AciStepOutcome {
            interval,
            covered,
            error_indicator,
            alpha_before: normalize_float(alpha_before),
            alpha_after: normalize_float(self.current_alpha),
            empirical_coverage: self.empirical_coverage(),
        })
    }

    /// Current cumulative online empirical coverage (`0.0` before any updates).
    #[must_use]
    pub fn empirical_coverage(&self) -> f64 {
        if self.steps_observed == 0 {
            0.0
        } else {
            normalize_float(usize_to_f64(self.covered_count) / usize_to_f64(self.steps_observed))
        }
    }

    fn current_radius(&self) -> f64 {
        if self.current_alpha <= 0.0 {
            return f64::INFINITY;
        }
        if self.current_alpha >= 1.0 {
            return 0.0;
        }
        let mut sorted = self.recent_scores.clone();
        sorted.sort_by(f64::total_cmp);
        let n = sorted.len();
        let target = usize_to_f64(n.saturating_add(1)) * (1.0 - self.current_alpha);
        let rank = ceil_rank(target, n);
        if rank > n {
            return f64::INFINITY;
        }
        sorted.get(rank.saturating_sub(1)).copied().unwrap_or(0.0)
    }
}

/// Direction of a detected drift or residual anomaly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriftDirection {
    /// Positive / upward shift above expected baseline.
    Upward,
    /// Negative / downward shift below expected baseline.
    Downward,
}

/// Configuration for the Page-Hinkley sequential changepoint detector.
#[derive(Debug, Clone, PartialEq)]
pub struct PageHinkleyConfig {
    /// Minimum admissible shift magnitude `delta >= 0.0`.
    pub delta: f64,
    /// Detection alarm threshold `lambda > 0.0`.
    pub lambda: f64,
    /// Minimum burn-in observations before raising an alarm.
    pub min_observations: usize,
    /// Detect both upward and downward shifts when `true`.
    pub two_sided: bool,
}

impl Default for PageHinkleyConfig {
    fn default() -> Self {
        Self {
            delta: 0.05,
            lambda: 15.0,
            min_observations: 10,
            two_sided: true,
        }
    }
}

/// Alarm emitted when Page-Hinkley detects a mean shift.
#[derive(Debug, Clone, PartialEq)]
pub struct DriftAlert {
    /// Zero-based stream index where detection crossed `lambda`.
    pub detected_at: usize,
    /// Estimated changepoint index where the cumulative sum reached its extremum.
    pub changepoint_index: usize,
    /// Direction of the detected mean shift.
    pub direction: DriftDirection,
    /// Page-Hinkley test statistic at alarm time.
    pub statistic: f64,
    /// Running mean at detection time.
    pub running_mean: f64,
}

/// Streaming Page-Hinkley changepoint / drift detector.
#[derive(Debug, Clone, PartialEq)]
pub struct PageHinkleyDetector {
    config: PageHinkleyConfig,
    count: usize,
    running_mean: f64,
    cum_pos: f64,
    min_pos: f64,
    min_pos_index: usize,
    cum_neg: f64,
    min_neg: f64,
    min_neg_index: usize,
    stream_offset: usize,
}

impl PageHinkleyDetector {
    /// Construct a new Page-Hinkley detector after validating its configuration.
    pub fn new(config: PageHinkleyConfig) -> Result<Self, ConformalError> {
        if !config.delta.is_finite() || config.delta < 0.0 {
            return Err(ConformalError::InvalidDetectorConfig(
                "Page-Hinkley delta must be finite and >= 0",
            ));
        }
        if !config.lambda.is_finite() || config.lambda <= 0.0 {
            return Err(ConformalError::InvalidDetectorConfig(
                "Page-Hinkley lambda must be finite and > 0",
            ));
        }
        Ok(Self {
            config,
            count: 0,
            running_mean: 0.0,
            cum_pos: 0.0,
            min_pos: 0.0,
            min_pos_index: 0,
            cum_neg: 0.0,
            min_neg: 0.0,
            min_neg_index: 0,
            stream_offset: 0,
        })
    }

    /// Reset internal cumulative statistics while preserving global stream index.
    pub fn reset(&mut self) {
        self.stream_offset = self.stream_offset.saturating_add(self.count);
        self.count = 0;
        self.running_mean = 0.0;
        self.cum_pos = 0.0;
        self.min_pos = 0.0;
        self.min_pos_index = self.stream_offset;
        self.cum_neg = 0.0;
        self.min_neg = 0.0;
        self.min_neg_index = self.stream_offset;
    }

    /// Observe one new stream value and return `Some(DriftAlert)` when a mean
    /// shift exceeds `lambda`.
    pub fn update(&mut self, value: f64) -> Result<Option<DriftAlert>, ConformalError> {
        if !value.is_finite() {
            return Err(ConformalError::NonFiniteInput("value"));
        }
        let global_idx = self.stream_offset.saturating_add(self.count);
        self.count = self.count.saturating_add(1);
        let c_f = usize_to_f64(self.count);
        self.running_mean += (value - self.running_mean) / c_f;

        self.cum_pos += value - self.running_mean - self.config.delta;
        if self.cum_pos < self.min_pos {
            self.min_pos = self.cum_pos;
            self.min_pos_index = global_idx;
        }
        let ph_pos = self.cum_pos - self.min_pos;

        let ph_neg = if self.config.two_sided {
            self.cum_neg += self.running_mean - value - self.config.delta;
            if self.cum_neg < self.min_neg {
                self.min_neg = self.cum_neg;
                self.min_neg_index = global_idx;
            }
            self.cum_neg - self.min_neg
        } else {
            0.0
        };

        if self.count < self.config.min_observations {
            return Ok(None);
        }

        if ph_pos > self.config.lambda && ph_pos >= ph_neg {
            return Ok(Some(DriftAlert {
                detected_at: global_idx,
                changepoint_index: self.min_pos_index,
                direction: DriftDirection::Upward,
                statistic: normalize_float(ph_pos),
                running_mean: normalize_float(self.running_mean),
            }));
        }
        if self.config.two_sided && ph_neg > self.config.lambda {
            return Ok(Some(DriftAlert {
                detected_at: global_idx,
                changepoint_index: self.min_neg_index,
                direction: DriftDirection::Downward,
                statistic: normalize_float(ph_neg),
                running_mean: normalize_float(self.running_mean),
            }));
        }
        Ok(None)
    }
}

/// Scan a complete series with Page-Hinkley, resetting after each alert to
/// report all sequential changepoints.
pub fn detect_changepoints(
    series: &[f64],
    config: &PageHinkleyConfig,
) -> Result<Vec<DriftAlert>, ConformalError> {
    let mut detector = PageHinkleyDetector::new(config.clone())?;
    let mut alerts = Vec::new();
    for &value in series {
        if let Some(alert) = detector.update(value)? {
            alerts.push(alert);
            detector.reset();
        }
    }
    Ok(alerts)
}

/// Standardized residual outlier finding.
#[derive(Debug, Clone, PartialEq)]
pub struct ResidualAnomalyFinding {
    /// Zero-based index of the anomalous residual.
    pub index: usize,
    /// Raw residual value.
    pub residual: f64,
    /// Robust standardized z-score `(residual - center) / scale`.
    pub standardized_score: f64,
    /// Applied absolute threshold.
    pub threshold: f64,
    /// Direction of the anomaly.
    pub direction: DriftDirection,
}

/// Detect anomalous residuals using robust median / MAD standardization
/// (falling back to sample standard deviation if `MAD == 0`).
pub fn detect_residual_anomalies(
    residuals: &[f64],
    z_threshold: f64,
) -> Result<Vec<ResidualAnomalyFinding>, ConformalError> {
    if !z_threshold.is_finite() || z_threshold <= 0.0 {
        return Err(ConformalError::InvalidDetectorConfig(
            "z_threshold must be finite and > 0",
        ));
    }
    if residuals.is_empty() {
        return Ok(Vec::new());
    }
    for &r in residuals {
        if !r.is_finite() {
            return Err(ConformalError::NonFiniteInput("residuals"));
        }
    }

    let center = median(residuals);
    let abs_devs: Vec<f64> = residuals.iter().map(|&r| (r - center).abs()).collect();
    let mad_scale = MAD_CONSISTENCY_SCALE * median(&abs_devs);
    let scale = if mad_scale > 1e-12 {
        mad_scale
    } else {
        let mean: f64 = residuals.iter().sum::<f64>() / usize_to_f64(residuals.len());
        let var: f64 = residuals
            .iter()
            .map(|&r| {
                let d = r - mean;
                d * d
            })
            .sum::<f64>()
            / usize_to_f64(residuals.len());
        var.sqrt()
    };

    if scale <= 1e-12 {
        return Ok(Vec::new());
    }

    let mut findings = Vec::new();
    for (index, &residual) in residuals.iter().enumerate() {
        let z = (residual - center) / scale;
        if z.abs() > z_threshold {
            findings.push(ResidualAnomalyFinding {
                index,
                residual: normalize_float(residual),
                standardized_score: normalize_float(z),
                threshold: z_threshold,
                direction: if z >= 0.0 {
                    DriftDirection::Upward
                } else {
                    DriftDirection::Downward
                },
            });
        }
    }
    Ok(findings)
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    let mid = n.checked_div(2).unwrap_or(0);
    if n.checked_rem(2) == Some(1) {
        sorted.get(mid).copied().unwrap_or(0.0)
    } else {
        let a = sorted.get(mid.saturating_sub(1)).copied().unwrap_or(0.0);
        let b = sorted.get(mid).copied().unwrap_or(0.0);
        f64::midpoint(a, b)
    }
}
