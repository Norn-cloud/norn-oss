//! Ontology-native Ring-0 data science primitives (#20).
//!
//! Pure, deterministic, zero-IO, zero-third-party-dependency,
//! `wasm32-unknown-unknown`-compatible statistical primitives:
//!
//! - [`crate::data_science::censoring`]: Declarative observation bounds (`right_censored_when`,
//!   `left_censored_when`, `interval_from`), exact Kaplan-Meier survival &
//!   hazard curves with Greenwood variance/confidence bands, and Weibull
//!   AFT/MLE survival estimation over entity lifecycles.
//! - [`crate::data_science::forecast`]: Bitemporal rolling-origin auto-tournament forecasting
//!   (`ASOF-KNOWLEDGE-1` leakage guard, `SeasonalNaive` floor, Croston/SBA
//!   intermittent demand, Damped Holt-Winters) and hierarchical `MinT` /
//!   WLS-Shrinkage coherent reconciliation (`METRIC-ADDITIVITY-1`).
//! - [`crate::data_science::conformal`]: Finite-sample Split Conformal Calibration, Gibbs & Candès
//!   Adaptive Conformal Inference (`ACI`), Page-Hinkley changepoint/drift
//!   detection, and robust standardized residual anomaly findings.
//! - [`crate::data_science::checker`]: Fail-closed Statistical Checker guarding temporal leakage,
//!   unhandled censoring, `n/p` sufficiency, Gram-matrix VIF collinearity,
//!   post-treatment colliders, and A/B Sample Ratio Mismatch / preregistration,
//!   emitting a canonical SHA-256 [`AnalysisReceipt`].

pub mod censoring;
pub mod checker;
pub mod conformal;
pub mod forecast;
pub mod receipt;
pub mod reconcile;

pub use censoring::{
    CensoredObservation, CensoringError, LifecycleDurationRecord, ObservationBoundsSpec,
    SurvivalCurve, SurvivalPoint, WeibullSurvivalFit, derive_lifecycle_observations,
    fit_weibull_survival, kaplan_meier, kaplan_meier_with_confidence,
};
pub use checker::{
    AnalysisReceipt, AnalysisVerdict, CheckerError, DATA_SCIENCE_CHECKER_VERSION, EvidenceLevel,
    ExperimentAuditSpec, FindingSeverity, StatisticalAuditInput, StatisticalAuditPolicy,
    StatisticalCheckCode, StatisticalFinding, check_statistical_study,
    check_statistical_study_with_policy, chi_squared_survival_p_value,
};
pub use conformal::{
    AciStepOutcome, AdaptiveConformalState, ConformalError, ConformalInterval, DriftAlert,
    DriftDirection, PageHinkleyConfig, PageHinkleyDetector, ResidualAnomalyFinding,
    SplitConformalCalibrator, detect_changepoints, detect_residual_anomalies,
};
pub use forecast::{
    BaselineComparison, BitemporalSeriesPoint, ForecastError, ForecastModelKind, HierarchySpec,
    ModelScore, ReconciledHierarchy, ReconciliationMethod, TournamentConfig, TournamentResult,
    reconcile_hierarchy, run_bitemporal_tournament, validate_asof_knowledge,
};

const ZERO_SNAP_TOL: f64 = 1e-13;
const PIVOT_SINGULAR_TOL: f64 = 1e-12;

/// Convert a `usize` to `f64` without `as` casts, working identically on
/// 32-bit (`wasm32`) and 64-bit targets.
pub(super) fn usize_to_f64(value: usize) -> f64 {
    let mut rem = u64::try_from(value).unwrap_or(u64::MAX);
    let mut acc = 0.0_f64;
    let mut scale = 1.0_f64;
    while rem > 0 {
        let low = u32::try_from(rem & 0xFFFF_FFFF).unwrap_or(0);
        acc += f64::from(low) * scale;
        rem = rem.checked_shr(32).unwrap_or(0);
        scale *= 4_294_967_296.0;
    }
    acc
}

/// Compute `ceil(target)` as a 1-based rank clamped into `[1, max_len]`
/// without `as` conversions. Returns `max_len + 1` when `target > max_len`.
pub(super) fn ceil_rank(target: f64, max_len: usize) -> usize {
    if !target.is_finite() || target <= 1.0 {
        return 1;
    }
    if target > usize_to_f64(max_len) + 1e-12 {
        return max_len.saturating_add(1);
    }
    let mut lo = 1_usize;
    let mut hi = max_len;
    while lo < hi {
        let mid = lo.saturating_add(hi.saturating_sub(lo).checked_div(2).unwrap_or(0));
        if usize_to_f64(mid) + 1e-12 >= target {
            hi = mid;
        } else {
            lo = mid.saturating_add(1);
        }
    }
    lo
}

/// Normalize signed zero and sub-tolerance numerical noise to `+0.0`.
pub(super) fn normalize_float(value: f64) -> f64 {
    if value.abs() <= ZERO_SNAP_TOL {
        0.0
    } else {
        value
    }
}

/// Canonical float representation matching `norn-projections` receipts.
pub(super) fn canonical_value(value: f64) -> f64 {
    let norm = normalize_float(value);
    if (norm - norm.round()).abs() <= 1e-10 {
        normalize_float(norm.round())
    } else {
        norm
    }
}

/// Deterministic square matrix inversion via `nalgebra` LU decomposition.
/// Returns `None` if the matrix is non-square, empty, non-finite, or
/// numerically singular.
pub(super) fn invert_matrix(matrix: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let n = matrix.len();
    if n == 0 {
        return None;
    }
    let mut data = Vec::with_capacity(n.saturating_mul(n));
    for row in matrix {
        if row.len() != n {
            return None;
        }
        for &val in row {
            if !val.is_finite() {
                return None;
            }
            data.push(val);
        }
    }
    let mat = nalgebra::DMatrix::from_row_slice(n, n, &data);
    if mat.determinant().abs() <= PIVOT_SINGULAR_TOL {
        return None;
    }
    let inv = mat.try_inverse()?;
    let mut out = Vec::with_capacity(n);
    for r in 0..n {
        let mut row = Vec::with_capacity(n);
        for c in 0..n {
            let v = inv.get((r, c)).copied().unwrap_or(0.0);
            if !v.is_finite() {
                return None;
            }
            row.push(normalize_float(v));
        }
        out.push(row);
    }
    Some(out)
}

/// Natural logarithm of the Gamma function via `statrs`.
pub(super) fn ln_gamma(x: f64) -> f64 {
    statrs::function::gamma::ln_gamma(x)
}

/// Regularized upper incomplete gamma function `Q(a, x) = Gamma(a, x) / Gamma(a)`
/// via `statrs`.
pub(super) fn regularized_gamma_q(a: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 1.0;
    }
    statrs::function::gamma::gamma_ur(a, x)
}
