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
    BitemporalSeriesPoint, ForecastError, ForecastModelKind, HierarchySpec, ModelScore,
    ReconciledHierarchy, ReconciliationMethod, TournamentConfig, TournamentResult,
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

/// Deterministic square matrix inversion via Gauss-Jordan elimination with
/// partial pivoting. Returns `None` if the matrix is non-square, empty,
/// non-finite, or numerically singular.
pub(super) fn invert_matrix(matrix: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let n = matrix.len();
    if n == 0 {
        return None;
    }
    let mut aug: Vec<Vec<f64>> = Vec::with_capacity(n);
    for (r, row) in matrix.iter().enumerate() {
        if row.len() != n {
            return None;
        }
        let mut ext = Vec::with_capacity(n.saturating_mul(2));
        for &val in row {
            if !val.is_finite() {
                return None;
            }
            ext.push(val);
        }
        for c in 0..n {
            ext.push(if r == c { 1.0 } else { 0.0 });
        }
        aug.push(ext);
    }

    let width = n.saturating_mul(2);
    for col in 0..n {
        let mut pivot_row = col;
        let mut best_abs = 0.0_f64;
        for (r, row) in aug.iter().enumerate().skip(col) {
            let val = row.get(col).copied().unwrap_or(0.0).abs();
            if val > best_abs {
                best_abs = val;
                pivot_row = r;
            }
        }
        if best_abs <= PIVOT_SINGULAR_TOL || !best_abs.is_finite() {
            return None;
        }
        if pivot_row != col {
            aug.swap(col, pivot_row);
        }

        let pivot = aug.get(col).and_then(|row| row.get(col)).copied()?;
        if let Some(prow) = aug.get_mut(col) {
            for entry in prow.iter_mut() {
                *entry /= pivot;
            }
        }

        let pivot_snapshot = aug.get(col)?.clone();
        for (r, row) in aug.iter_mut().enumerate() {
            if r == col {
                continue;
            }
            let factor = row.get(col).copied().unwrap_or(0.0);
            if factor.abs() <= ZERO_SNAP_TOL {
                continue;
            }
            for c in col..width {
                let pv = pivot_snapshot.get(c).copied().unwrap_or(0.0);
                if let Some(cell) = row.get_mut(c) {
                    *cell -= factor * pv;
                }
            }
        }
    }

    let mut inv = Vec::with_capacity(n);
    for row in &aug {
        let mut out_row = Vec::with_capacity(n);
        for c in n..width {
            let v = row.get(c).copied().unwrap_or(0.0);
            if !v.is_finite() {
                return None;
            }
            out_row.push(normalize_float(v));
        }
        inv.push(out_row);
    }
    Some(inv)
}

/// Natural logarithm of the Gamma function via the 9-term Lanczos approximation,
/// accurate to ~14 digits for `x > 0`.
pub(super) fn ln_gamma(x: f64) -> f64 {
    const COEFFS: [f64; 9] = [
        0.999_999_999_999_809_9,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    let z = x - 1.0;
    let [c0, rest @ ..] = COEFFS;
    let mut sum = c0;
    for (idx, &coeff) in rest.iter().enumerate() {
        sum += coeff / (z + usize_to_f64(idx.saturating_add(1)));
    }
    let t = z + 7.5;
    0.5 * (2.0 * std::f64::consts::PI).ln() + (z + 0.5) * t.ln() - t + sum.ln()
}

/// Regularized upper incomplete gamma function `Q(a, x) = Gamma(a, x) / Gamma(a)`.
pub(super) fn regularized_gamma_q(a: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 1.0;
    }
    if x < a + 1.0 {
        1.0 - gamma_series_p(a, x)
    } else {
        gamma_cf_q(a, x)
    }
}

fn gamma_series_p(a: f64, x: f64) -> f64 {
    let gln = ln_gamma(a);
    let mut ap = a;
    let mut term = 1.0 / a;
    let mut sum = term;
    for _ in 0..200 {
        ap += 1.0;
        term *= x / ap;
        sum += term;
        if term.abs() < sum.abs() * 1e-14 {
            break;
        }
    }
    sum * (-x + a * x.ln() - gln).exp()
}

fn gamma_cf_q(shape: f64, x_val: f64) -> f64 {
    const FPMIN: f64 = 1e-300;
    let gln = ln_gamma(shape);
    let mut denom = x_val + 1.0 - shape;
    let mut cf_c = 1.0 / FPMIN;
    let mut cf_d = 1.0 / denom;
    let mut acc = cf_d;
    for step in 1_usize..=200 {
        let step_f = usize_to_f64(step);
        let coeff = -step_f * (step_f - shape);
        denom += 2.0;
        cf_d = coeff * cf_d + denom;
        if cf_d.abs() < FPMIN {
            cf_d = FPMIN;
        }
        cf_c = denom + coeff / cf_c;
        if cf_c.abs() < FPMIN {
            cf_c = FPMIN;
        }
        cf_d = 1.0 / cf_d;
        let factor = cf_d * cf_c;
        acc *= factor;
        if (factor - 1.0).abs() < 1e-14 {
            break;
        }
    }
    (-x_val + shape * x_val.ln() - gln).exp() * acc
}
