//! Bitemporal auto-tournament forecasting and hierarchical `MinT` coherent
//! reconciliation (#20, #207).
//!
//! Enforces `ASOF-KNOWLEDGE-1` temporal-leakage refusal before fitting,
//! benchmarks deterministic statistical models (`SeasonalNaive` floor,
//! Croston/SBA intermittent demand, and Damped Holt-Winters / Exponential
//! Smoothing via `anofox-forecast`) across rolling origins, and re-exports
//! hierarchical `MinT` / WLS-Shrinkage coherent reconciliation
//! (`METRIC-ADDITIVITY-1`).
//!
//! Ring 0 — pure, deterministic, zero IO, `wasm32-unknown-unknown` compatible.

use std::collections::BTreeMap;
use std::fmt;

use anofox_forecast::core::{Frequency, TimeSeries, generate_future_timestamps};
use anofox_forecast::models::Forecaster as _;
use anofox_forecast::models::baseline::SeasonalNaive;
use anofox_forecast::models::exponential::{ETS, ETSSpec};
use anofox_forecast::models::intermittent::Croston;

pub use super::reconcile::{
    HierarchySpec, ReconciledHierarchy, ReconciliationMethod, reconcile_hierarchy,
};
use super::{normalize_float, usize_to_f64};

const INTERMITTENCY_ZERO_THRESHOLD: f64 = 0.30;
const SCORE_TIE_TOL: f64 = 1e-12;

/// Single bitemporal time-series observation with explicit event (`effective_time`)
/// and knowledge (`knowledge_time`) coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct BitemporalSeriesPoint {
    /// Business/event timestamp at which the value occurred.
    pub effective_time: i64,
    /// System timestamp at which this value became known (`ASOF-KNOWLEDGE-1`).
    pub knowledge_time: i64,
    /// Observed metric value.
    pub value: f64,
    /// Whether this observation is right-censored (for example, a stockout day).
    pub censored: bool,
}

/// Candidate forecasting model family in the bitemporal tournament.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ForecastModelKind {
    /// Mandatory naive seasonal baseline floor (`y_{t+h} = y_{t+h-m}`).
    SeasonalNaive,
    /// Syntetos-Boylan Approximation (Croston/SBA) for sparse intermittent counts.
    CrostonSba,
    /// Damped-trend Holt-Winters / Exponential Smoothing (`ETS(A, Ad, A/N)`).
    DampedHoltWinters,
}

impl ForecastModelKind {
    /// Stable canonical string name for receipts and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SeasonalNaive => "seasonal_naive",
            Self::CrostonSba => "croston_sba",
            Self::DampedHoltWinters => "damped_holt_winters",
        }
    }

    const fn tie_rank(self) -> u8 {
        match self {
            Self::DampedHoltWinters => 0,
            Self::CrostonSba => 1,
            Self::SeasonalNaive => 2,
        }
    }
}

/// Configuration for a leakage-free rolling-origin bitemporal tournament.
#[derive(Debug, Clone, PartialEq)]
pub struct TournamentConfig {
    /// Forecast horizon `H >= 1`.
    pub horizon: usize,
    /// Seasonal cycle period `m >= 1` (`1` for non-seasonal series).
    pub season_length: usize,
    /// Minimum training history length before the first rolling origin.
    pub min_train_len: usize,
    /// Maximum number of rolling-origin evaluation folds.
    pub max_origins: usize,
    /// Target pinball quantile in `(0.0, 1.0)` (default `0.5`).
    pub target_quantile: f64,
    /// Explicit `ASOF-KNOWLEDGE-1` cutoff; when `None`, defaults to the last
    /// series point's `effective_time`.
    pub knowledge_cutoff: Option<i64>,
}

impl Default for TournamentConfig {
    fn default() -> Self {
        Self {
            horizon: 1,
            season_length: 1,
            min_train_len: 6,
            max_origins: 8,
            target_quantile: 0.5,
            knowledge_cutoff: None,
        }
    }
}

/// Out-of-sample rolling-origin evaluation metrics for one candidate model.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelScore {
    /// Candidate model family.
    pub model: ForecastModelKind,
    /// Out-of-sample pinball loss at `target_quantile`.
    pub pinball_loss: f64,
    /// Weighted Absolute Percentage Error (`sum |e| / sum |y|`).
    pub wape: f64,
    /// Mean Absolute Scaled Error relative to in-sample `SeasonalNaive`.
    pub mase: f64,
    /// Out-of-sample Root Mean Squared Error.
    pub rmse: f64,
    /// Number of rolling-origin folds evaluated.
    pub folds_evaluated: usize,
}

/// How the selected model scored against the seasonal naive baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaselineComparison {
    MatchedOrImproved,
    Worse,
}

/// Deterministic output of [`run_bitemporal_tournament`].
#[derive(Debug, Clone, PartialEq)]
pub struct TournamentResult {
    /// Selected winning model family.
    pub winner: ForecastModelKind,
    /// `true` when the series met the sparse/zero-heavy intermittent criteria.
    pub intermittent_series: bool,
    /// Fraction of observations equal to zero (`|value| <= 1e-12`).
    pub zero_fraction: f64,
    /// Ranked candidate model scores (best first).
    pub scores: Vec<ModelScore>,
    /// Multi-step point forecasts produced by `winner` refit on full history.
    pub point_forecasts: Vec<f64>,
    /// Out-of-sample residuals (`actual - forecast`) from `winner` across folds,
    /// ready for split conformal calibration.
    pub calibration_residuals: Vec<f64>,
    /// The winning score relative to `SeasonalNaive`.
    pub baseline_comparison: BaselineComparison,
}

impl TournamentResult {
    /// Whether the winning model matched or improved on the seasonal naive baseline.
    #[must_use]
    pub const fn beats_seasonal_naive(&self) -> bool {
        matches!(
            self.baseline_comparison,
            BaselineComparison::MatchedOrImproved
        )
    }
}

/// Errors produced by bitemporal forecasting or hierarchical reconciliation.
#[derive(Debug, Clone, PartialEq)]
pub enum ForecastError {
    /// Training snapshot violated `ASOF-KNOWLEDGE-1` (`knowledge_time > cutoff`).
    TemporalLeakage {
        /// Event time of the leaking observation.
        effective_time: i64,
        /// Knowledge time exceeding the split cutoff.
        knowledge_time: i64,
        /// Enforced knowledge cutoff timestamp.
        cutoff: i64,
    },
    /// Series did not contain enough observations for the requested tournament.
    InsufficientHistory {
        /// Minimum observations required.
        required: usize,
        /// Actual observations supplied.
        actual: usize,
    },
    /// Configuration or input parameter was invalid.
    InvalidParameter(&'static str),
    /// Input series contained a non-finite floating-point value.
    NonFiniteValue {
        /// Zero-based index of the offending observation.
        index: usize,
        /// Offending numeric value.
        value: f64,
    },
    /// Hierarchy matrix dimensions or node lists were inconsistent.
    HierarchyMismatch(&'static str),
    /// Projection matrix `S^T W^{-1} S` was numerically singular.
    SingularReconciliationMatrix,
}

impl fmt::Display for ForecastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TemporalLeakage {
                effective_time,
                knowledge_time,
                cutoff,
            } => write!(
                f,
                "ASOF-KNOWLEDGE-1 temporal leakage: effective_time={effective_time} has knowledge_time={knowledge_time} > cutoff={cutoff}"
            ),
            Self::InsufficientHistory { required, actual } => {
                write!(
                    f,
                    "insufficient history: required >= {required}, got {actual}"
                )
            }
            Self::InvalidParameter(msg) => write!(f, "invalid forecast parameter: {msg}"),
            Self::NonFiniteValue { index, value } => {
                write!(f, "non-finite value at index {index}: {value}")
            }
            Self::HierarchyMismatch(msg) => write!(f, "hierarchy mismatch: {msg}"),
            Self::SingularReconciliationMatrix => {
                write!(f, "reconciliation projection matrix is singular")
            }
        }
    }
}

impl std::error::Error for ForecastError {}

/// Enforce `ASOF-KNOWLEDGE-1`: refuse any training split containing a point
/// whose `knowledge_time` exceeds `knowledge_cutoff`.
pub fn validate_asof_knowledge(
    points: &[BitemporalSeriesPoint],
    knowledge_cutoff: i64,
) -> Result<(), ForecastError> {
    for pt in points {
        if pt.knowledge_time > knowledge_cutoff {
            return Err(ForecastError::TemporalLeakage {
                effective_time: pt.effective_time,
                knowledge_time: pt.knowledge_time,
                cutoff: knowledge_cutoff,
            });
        }
    }
    Ok(())
}

/// Run a deterministic, leakage-free rolling-origin bitemporal forecast
/// tournament across `SeasonalNaive`, `CrostonSba`, and `DampedHoltWinters`.
pub fn run_bitemporal_tournament(
    series: &[BitemporalSeriesPoint],
    config: &TournamentConfig,
) -> Result<TournamentResult, ForecastError> {
    validate_config(config)?;
    for (index, pt) in series.iter().enumerate() {
        if !pt.value.is_finite() {
            return Err(ForecastError::NonFiniteValue {
                index,
                value: pt.value,
            });
        }
    }

    let min_required = config.min_train_len.saturating_add(config.horizon);
    if series.len() < min_required {
        return Err(ForecastError::InsufficientHistory {
            required: min_required,
            actual: series.len(),
        });
    }

    let mut ordered = series.to_vec();
    ordered.sort_by_key(|p| (p.effective_time, p.knowledge_time));

    let global_cutoff = config
        .knowledge_cutoff
        .unwrap_or_else(|| ordered.last().map_or(0, |p| p.effective_time));
    validate_asof_knowledge(&ordered, global_cutoff)?;

    let n = ordered.len();
    let max_split = n.saturating_sub(config.horizon);
    let total_possible = max_split
        .saturating_sub(config.min_train_len)
        .saturating_add(1);
    let fold_count = total_possible.min(config.max_origins).max(1);
    let first_split = max_split.saturating_sub(fold_count.saturating_sub(1));

    if config.knowledge_cutoff.is_none() {
        for split in first_split..=max_split {
            if let (Some(train), Some(origin)) = (
                ordered.get(..split),
                split.checked_sub(1).and_then(|i| ordered.get(i)),
            ) {
                validate_asof_knowledge(train, origin.effective_time)?;
            }
        }
    }

    let zero_count = ordered.iter().filter(|p| p.value.abs() <= 1e-12).count();
    let zero_fraction = usize_to_f64(zero_count) / usize_to_f64(n);
    let all_non_negative = ordered.iter().all(|p| p.value >= -1e-12);
    let intermittent_series = all_non_negative && zero_fraction >= INTERMITTENCY_ZERO_THRESHOLD;

    let candidates: Vec<ForecastModelKind> = if intermittent_series {
        vec![
            ForecastModelKind::SeasonalNaive,
            ForecastModelKind::CrostonSba,
        ]
    } else {
        vec![
            ForecastModelKind::SeasonalNaive,
            ForecastModelKind::CrostonSba,
            ForecastModelKind::DampedHoltWinters,
        ]
    };

    let mut scores = Vec::with_capacity(candidates.len());
    let mut residual_map: BTreeMap<ForecastModelKind, Vec<f64>> = BTreeMap::new();
    let mase_scale = seasonal_naive_scale(&ordered, config.season_length);

    for &model in &candidates {
        let (score, residuals) = evaluate_candidate_model(
            model,
            &ordered,
            first_split..=max_split,
            config,
            mase_scale,
            fold_count,
        );
        residual_map.insert(model, residuals);
        scores.push(score);
    }

    scores.sort_by(|a, b| compare_scores(a, b, intermittent_series));
    let winner = scores
        .first()
        .map_or(ForecastModelKind::SeasonalNaive, |s| s.model);
    let naive_pinball = scores
        .iter()
        .find(|s| s.model == ForecastModelKind::SeasonalNaive)
        .map_or(f64::INFINITY, |s| s.pinball_loss);
    let winner_pinball = scores.first().map_or(f64::INFINITY, |s| s.pinball_loss);
    let beats_seasonal_naive = winner_pinball <= naive_pinball + SCORE_TIE_TOL;

    let point_forecasts = fit_and_forecast(winner, &ordered, config.horizon, config.season_length)
        .into_iter()
        .map(normalize_float)
        .collect();
    let calibration_residuals = residual_map.remove(&winner).unwrap_or_default();

    Ok(TournamentResult {
        winner,
        intermittent_series,
        zero_fraction: normalize_float(zero_fraction),
        scores,
        point_forecasts,
        calibration_residuals,
        baseline_comparison: if beats_seasonal_naive {
            BaselineComparison::MatchedOrImproved
        } else {
            BaselineComparison::Worse
        },
    })
}

fn evaluate_candidate_model(
    model: ForecastModelKind,
    ordered: &[BitemporalSeriesPoint],
    splits: std::ops::RangeInclusive<usize>,
    config: &TournamentConfig,
    mase_scale: f64,
    fold_count: usize,
) -> (ModelScore, Vec<f64>) {
    let mut pinball_sum = 0.0_f64;
    let mut abs_err_sum = 0.0_f64;
    let mut sq_err_sum = 0.0_f64;
    let mut abs_actual_sum = 0.0_f64;
    let mut count = 0_usize;
    let mut residuals = Vec::new();

    for split in splits {
        let Some(train) = ordered.get(..split) else {
            continue;
        };
        let Some(test) = ordered.get(split..split.saturating_add(config.horizon)) else {
            continue;
        };
        let preds = fit_and_forecast(model, train, config.horizon, config.season_length);
        for (actual_pt, &pred) in test.iter().zip(preds.iter()) {
            let err = actual_pt.value - pred;
            residuals.push(normalize_float(err));
            pinball_sum += pinball(err, config.target_quantile);
            abs_err_sum += err.abs();
            sq_err_sum += err * err;
            abs_actual_sum += actual_pt.value.abs();
            count = count.saturating_add(1);
        }
    }

    let denom = usize_to_f64(count.max(1));
    let mean_abs_err = abs_err_sum / denom;
    let wape = if abs_actual_sum <= 1e-12 {
        0.0
    } else {
        abs_err_sum / abs_actual_sum
    };
    let scaled_err = if mase_scale <= 1e-12 {
        mean_abs_err
    } else {
        mean_abs_err / mase_scale
    };

    (
        ModelScore {
            model,
            pinball_loss: normalize_float(pinball_sum / denom),
            wape: normalize_float(wape),
            mase: normalize_float(scaled_err),
            rmse: normalize_float((sq_err_sum / denom).sqrt()),
            folds_evaluated: fold_count,
        },
        residuals,
    )
}

fn validate_config(config: &TournamentConfig) -> Result<(), ForecastError> {
    if config.horizon == 0 {
        return Err(ForecastError::InvalidParameter("horizon must be >= 1"));
    }
    if config.season_length == 0 {
        return Err(ForecastError::InvalidParameter(
            "season_length must be >= 1",
        ));
    }
    if config.min_train_len < 2 {
        return Err(ForecastError::InvalidParameter(
            "min_train_len must be >= 2",
        ));
    }
    if config.max_origins == 0 {
        return Err(ForecastError::InvalidParameter("max_origins must be >= 1"));
    }
    if !config.target_quantile.is_finite()
        || config.target_quantile <= 0.0
        || config.target_quantile >= 1.0
    {
        return Err(ForecastError::InvalidParameter(
            "target_quantile must lie in (0, 1)",
        ));
    }
    Ok(())
}

fn pinball(error: f64, quantile: f64) -> f64 {
    if error >= 0.0 {
        quantile * error
    } else {
        (quantile - 1.0) * error
    }
}

fn compare_scores(a: &ModelScore, b: &ModelScore, intermittent: bool) -> std::cmp::Ordering {
    if intermittent && (a.pinball_loss - b.pinball_loss).abs() <= SCORE_TIE_TOL {
        if (a.rmse - b.rmse).abs() > SCORE_TIE_TOL {
            return a.rmse.total_cmp(&b.rmse);
        }
    } else if (a.pinball_loss - b.pinball_loss).abs() > SCORE_TIE_TOL {
        return a.pinball_loss.total_cmp(&b.pinball_loss);
    }
    if (a.wape - b.wape).abs() > SCORE_TIE_TOL {
        return a.wape.total_cmp(&b.wape);
    }
    if (a.mase - b.mase).abs() > SCORE_TIE_TOL {
        return a.mase.total_cmp(&b.mase);
    }
    a.model.tie_rank().cmp(&b.model.tie_rank())
}

fn seasonal_naive_scale(series: &[BitemporalSeriesPoint], season_length: usize) -> f64 {
    let lag = if series.len() > season_length {
        season_length
    } else {
        1
    };
    let mut sum = 0.0_f64;
    let mut count = 0_usize;
    for idx in lag..series.len() {
        if let (Some(curr), Some(prev)) = (series.get(idx), series.get(idx.saturating_sub(lag))) {
            sum += (curr.value - prev.value).abs();
            count = count.saturating_add(1);
        }
    }
    if count == 0 {
        0.0
    } else {
        sum / usize_to_f64(count)
    }
}

fn fit_and_forecast(
    model: ForecastModelKind,
    train: &[BitemporalSeriesPoint],
    horizon: usize,
    season_length: usize,
) -> Vec<f64> {
    match model {
        ForecastModelKind::SeasonalNaive => forecast_seasonal_naive(train, horizon, season_length),
        ForecastModelKind::CrostonSba => forecast_croston_sba(train, horizon),
        ForecastModelKind::DampedHoltWinters => {
            forecast_damped_holt_winters(train, horizon, season_length)
        }
    }
}

fn default_origin<T: Default>() -> T {
    T::default()
}

fn build_time_series(train: &[BitemporalSeriesPoint]) -> Option<TimeSeries> {
    let values: Vec<f64> = train.iter().map(|pt| pt.value).collect();
    let origin = default_origin();
    let timestamps = generate_future_timestamps(&origin, &Frequency::Months(1), values.len());
    TimeSeries::univariate(timestamps, values).ok()
}

fn forecast_seasonal_naive(
    train: &[BitemporalSeriesPoint],
    horizon: usize,
    season_length: usize,
) -> Vec<f64> {
    let period = season_length.max(1);
    if let Some(ts) = build_time_series(train) {
        let mut model = SeasonalNaive::new(period);
        if model.fit(&ts).is_ok()
            && let Ok(fc) = model.predict(horizon)
        {
            let preds = fc.primary();
            if preds.len() == horizon && preds.iter().all(|v| v.is_finite()) {
                return preds.to_vec();
            }
        }
    }
    let last = train.last().map_or(0.0, |p| p.value);
    vec![last; horizon]
}

fn forecast_croston_sba(train: &[BitemporalSeriesPoint], horizon: usize) -> Vec<f64> {
    if !train.iter().any(|p| p.value > 1e-12) {
        return vec![0.0; horizon];
    }
    if let Some(ts) = build_time_series(train) {
        let mut model = Croston::new().sba_optimized();
        if model.fit(&ts).is_ok()
            && let Ok(fc) = model.predict(horizon)
        {
            let preds = fc.primary();
            if preds.len() == horizon && preds.iter().all(|v| v.is_finite()) {
                return preds.iter().map(|&v| v.max(0.0)).collect();
            }
        }
    }
    vec![0.0; horizon]
}

fn forecast_damped_holt_winters(
    train: &[BitemporalSeriesPoint],
    horizon: usize,
    season_length: usize,
) -> Vec<f64> {
    let use_seasonal = season_length > 1 && train.len() >= season_length.saturating_mul(2);
    if let Some(ts) = build_time_series(train) {
        let mut model = if use_seasonal {
            ETS::new(ETSSpec::aada(), season_length)
        } else {
            ETS::new(ETSSpec::aadn(), 1)
        };
        if model.fit(&ts).is_ok()
            && let Ok(fc) = model.predict(horizon)
        {
            let preds = fc.primary();
            if preds.len() == horizon && preds.iter().all(|v| v.is_finite()) {
                return preds.to_vec();
            }
        }
    }
    forecast_seasonal_naive(train, horizon, season_length)
}
