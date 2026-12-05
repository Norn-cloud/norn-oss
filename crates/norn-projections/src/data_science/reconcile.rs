//! Hierarchical `MinT` / WLS-Shrinkage coherent forecast reconciliation (#20).
//!
//! Enforces exact summing-matrix additivity (`S * b_tilde == y_tilde`) across
//! Norn's entity hierarchies (`METRIC-ADDITIVITY-1`, for example
//! `SKU -> Category -> Store -> Total`).
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::BTreeMap;

use super::forecast::ForecastError;
use super::{invert_matrix, normalize_float, usize_to_f64};

const VARIANCE_RIDGE: f64 = 1e-9;

/// Hierarchical entity tree specification enforcing `METRIC-ADDITIVITY-1`
/// (`y = S * b`).
#[derive(Debug, Clone, PartialEq)]
pub struct HierarchySpec {
    /// Names of all `m` nodes in the hierarchy (aggregates and bottom leaves).
    pub node_names: Vec<String>,
    /// Names of the `b` bottom-level leaf nodes.
    pub bottom_names: Vec<String>,
    /// `m x b` summing matrix `S` mapping bottom-level values to all nodes.
    pub summing_matrix: Vec<Vec<f64>>,
}

/// Covariance weighting strategy for hierarchical forecast reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconciliationMethod {
    /// Ordinary Least Squares (`W = I`).
    Ols,
    /// Structural WLS (`W = diag(S * 1)`), requiring no historical residuals.
    WlsStructural,
    /// Diagonal variance-scaled WLS (`W = diag(sigma_i^2)`).
    WlsVariance,
    /// Minimum Trace with Schäfer-Strimmer / Ledoit-Wolf shrinkage covariance.
    MinTShrinkage,
}

/// Coherently reconciled hierarchical forecasts satisfying `S * b_tilde == y_tilde`.
#[derive(Debug, Clone, PartialEq)]
pub struct ReconciledHierarchy {
    /// Reconciled forecasts keyed by all node names.
    pub reconciled_all: BTreeMap<String, f64>,
    /// Reconciled bottom-level forecasts keyed by leaf node names.
    pub reconciled_bottom: BTreeMap<String, f64>,
    /// Reconciled forecasts aligned with [`HierarchySpec::node_names`].
    pub reconciled_vector: Vec<f64>,
    /// Reconciled bottom-level forecasts aligned with [`HierarchySpec::bottom_names`].
    pub bottom_vector: Vec<f64>,
    /// Estimated shrinkage intensity `lambda in [0, 1]` for `MinTShrinkage`.
    pub shrinkage_lambda: Option<f64>,
    /// Verified `max_i |y_tilde[i] - (S * b_tilde)[i]|`.
    pub max_coherence_error: f64,
}

/// Reconcile incoherent base forecasts over an entity hierarchy (`S * b_tilde == y_tilde`)
/// using OLS, WLS, or `MinT` shrinkage covariance reconciliation.
pub fn reconcile_hierarchy(
    spec: &HierarchySpec,
    base_forecasts: &[f64],
    residuals: Option<&[Vec<f64>]>,
    method: ReconciliationMethod,
) -> Result<ReconciledHierarchy, ForecastError> {
    let m = spec.node_names.len();
    let b = spec.bottom_names.len();
    if m == 0 || b == 0 || b > m {
        return Err(ForecastError::HierarchyMismatch(
            "hierarchy must have non-empty nodes and bottom_names.len() <= node_names.len()",
        ));
    }
    if spec.summing_matrix.len() != m {
        return Err(ForecastError::HierarchyMismatch(
            "summing_matrix row count must equal node_names.len()",
        ));
    }
    if base_forecasts.len() != m {
        return Err(ForecastError::HierarchyMismatch(
            "base_forecasts length must equal node_names.len()",
        ));
    }
    for (idx, &v) in base_forecasts.iter().enumerate() {
        if !v.is_finite() {
            return Err(ForecastError::NonFiniteValue {
                index: idx,
                value: v,
            });
        }
    }
    for row in &spec.summing_matrix {
        if row.len() != b {
            return Err(ForecastError::HierarchyMismatch(
                "every summing_matrix row must have bottom_names.len() columns",
            ));
        }
        if row.iter().any(|v| !v.is_finite()) {
            return Err(ForecastError::HierarchyMismatch(
                "summing_matrix contains non-finite entries",
            ));
        }
    }

    let (w_inv, shrinkage_lambda) = build_weight_inverse(spec, residuals, method)?;
    let st_winv = mat_transpose_mul(&spec.summing_matrix, &w_inv, b, m);
    let gram = mat_mul(&st_winv, &spec.summing_matrix, b, m, b);
    let gram_inv = invert_matrix(&gram).ok_or(ForecastError::SingularReconciliationMatrix)?;
    let rhs = mat_vec_mul(&st_winv, base_forecasts);
    let bottom_vector: Vec<f64> = mat_vec_mul(&gram_inv, &rhs)
        .into_iter()
        .map(normalize_float)
        .collect();

    let mut reconciled_vector = Vec::with_capacity(m);
    let mut max_coherence_error = 0.0_f64;
    for s_row in &spec.summing_matrix {
        let mut acc = 0.0_f64;
        for (j, &s_ij) in s_row.iter().enumerate() {
            acc += s_ij * bottom_vector.get(j).copied().unwrap_or(0.0);
        }
        let val = normalize_float(acc);
        max_coherence_error = max_coherence_error.max((val - acc).abs());
        reconciled_vector.push(val);
    }

    let reconciled_all = spec
        .node_names
        .iter()
        .zip(reconciled_vector.iter())
        .map(|(name, &val)| (name.clone(), val))
        .collect();
    let reconciled_bottom = spec
        .bottom_names
        .iter()
        .zip(bottom_vector.iter())
        .map(|(name, &val)| (name.clone(), val))
        .collect();

    Ok(ReconciledHierarchy {
        reconciled_all,
        reconciled_bottom,
        reconciled_vector,
        bottom_vector,
        shrinkage_lambda,
        max_coherence_error: normalize_float(max_coherence_error),
    })
}

fn mat_transpose_mul(s: &[Vec<f64>], w_inv: &[Vec<f64>], b: usize, m: usize) -> Vec<Vec<f64>> {
    let mut out = vec![vec![0.0_f64; m]; b];
    for j in 0..b {
        for k in 0..m {
            let mut acc = 0.0_f64;
            for i in 0..m {
                let s_ij = s.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0.0);
                let wi_ik = w_inv.get(i).and_then(|r| r.get(k)).copied().unwrap_or(0.0);
                acc += s_ij * wi_ik;
            }
            if let Some(cell) = out.get_mut(j).and_then(|r| r.get_mut(k)) {
                *cell = acc;
            }
        }
    }
    out
}

fn mat_mul(
    a: &[Vec<f64>],
    b_mat: &[Vec<f64>],
    rows: usize,
    inner: usize,
    cols: usize,
) -> Vec<Vec<f64>> {
    let mut out = vec![vec![0.0_f64; cols]; rows];
    for r in 0..rows {
        for c in 0..cols {
            let mut acc = 0.0_f64;
            for k in 0..inner {
                let lhs = a.get(r).and_then(|row| row.get(k)).copied().unwrap_or(0.0);
                let rhs = b_mat
                    .get(k)
                    .and_then(|row| row.get(c))
                    .copied()
                    .unwrap_or(0.0);
                acc += lhs * rhs;
            }
            if let Some(cell) = out.get_mut(r).and_then(|row| row.get_mut(c)) {
                *cell = acc;
            }
        }
    }
    out
}

fn mat_vec_mul(mat: &[Vec<f64>], vec_x: &[f64]) -> Vec<f64> {
    mat.iter()
        .map(|row| {
            row.iter()
                .zip(vec_x.iter())
                .map(|(&a, &b)| a * b)
                .sum::<f64>()
        })
        .collect()
}

fn diag_inv_from_weights(weights: &[f64]) -> Vec<Vec<f64>> {
    let m = weights.len();
    let mut out = vec![vec![0.0_f64; m]; m];
    for (i, &w) in weights.iter().enumerate() {
        if let Some(cell) = out.get_mut(i).and_then(|r| r.get_mut(i)) {
            *cell = 1.0 / w.max(VARIANCE_RIDGE);
        }
    }
    out
}

fn build_weight_inverse(
    spec: &HierarchySpec,
    residuals: Option<&[Vec<f64>]>,
    method: ReconciliationMethod,
) -> Result<(Vec<Vec<f64>>, Option<f64>), ForecastError> {
    let m = spec.node_names.len();
    match method {
        ReconciliationMethod::Ols => Ok((diag_inv_from_weights(&vec![1.0; m]), None)),
        ReconciliationMethod::WlsStructural => {
            let weights: Vec<f64> = spec
                .summing_matrix
                .iter()
                .map(|row| row.iter().map(|v| v.abs()).sum::<f64>())
                .collect();
            Ok((diag_inv_from_weights(&weights), None))
        }
        ReconciliationMethod::WlsVariance => {
            let res = validate_residuals(residuals, m)?;
            let t_f = usize_to_f64(res.len());
            let vars: Vec<f64> = (0..m)
                .map(|i| {
                    res.iter()
                        .map(|row| {
                            let v = row.get(i).copied().unwrap_or(0.0);
                            v * v
                        })
                        .sum::<f64>()
                        / t_f
                })
                .collect();
            Ok((diag_inv_from_weights(&vars), None))
        }
        ReconciliationMethod::MinTShrinkage => {
            let res = validate_residuals(residuals, m)?;
            let t_len = res.len();
            let t_f = usize_to_f64(t_len);

            let mut cov = vec![vec![0.0_f64; m]; m];
            for i in 0..m {
                for j in 0..m {
                    let s: f64 = res
                        .iter()
                        .map(|row| {
                            let ei = row.get(i).copied().unwrap_or(0.0);
                            let ej = row.get(j).copied().unwrap_or(0.0);
                            ei * ej
                        })
                        .sum::<f64>()
                        / t_f;
                    if let Some(cell) = cov.get_mut(i).and_then(|r| r.get_mut(j)) {
                        *cell = if i == j { s.max(VARIANCE_RIDGE) } else { s };
                    }
                }
            }

            let diag_vars: Vec<f64> = (0..m)
                .map(|i| {
                    cov.get(i)
                        .and_then(|r| r.get(i))
                        .copied()
                        .unwrap_or(VARIANCE_RIDGE)
                })
                .collect();
            let stds: Vec<f64> = diag_vars.iter().map(|v| v.sqrt()).collect();

            // Schäfer-Strimmer correlation shrinkage intensity lambda in [0, 1].
            let mut num = 0.0_f64;
            let mut den = 0.0_f64;
            let denom_scale = t_f * usize_to_f64(t_len.saturating_sub(1)).max(1.0);
            for i in 0..m {
                let si = stds.get(i).copied().unwrap_or(1.0);
                for j in i.saturating_add(1)..m {
                    let sj = stds.get(j).copied().unwrap_or(1.0);
                    let r_ij =
                        cov.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0.0) / (si * sj);
                    let sum_sq: f64 = res
                        .iter()
                        .map(|row| {
                            let zi = row.get(i).copied().unwrap_or(0.0) / si;
                            let zj = row.get(j).copied().unwrap_or(0.0) / sj;
                            let diff = zi * zj - r_ij;
                            diff * diff
                        })
                        .sum();
                    num += sum_sq / denom_scale;
                    den += r_ij * r_ij;
                }
            }
            let lambda = if den <= 1e-12 {
                1.0
            } else {
                (num / den).clamp(0.0, 1.0)
            };

            let mut shrunk = cov;
            for (i, row) in shrunk.iter_mut().enumerate() {
                for (j, cell) in row.iter_mut().enumerate() {
                    if i != j {
                        *cell *= 1.0 - lambda;
                    }
                }
            }

            if let Some(inv) = invert_matrix(&shrunk) {
                Ok((inv, Some(normalize_float(lambda))))
            } else {
                Ok((diag_inv_from_weights(&diag_vars), Some(1.0)))
            }
        }
    }
}

fn validate_residuals(
    residuals: Option<&[Vec<f64>]>,
    m: usize,
) -> Result<&[Vec<f64>], ForecastError> {
    let Some(res) = residuals else {
        return Err(ForecastError::InvalidParameter(
            "WLS/MinT reconciliation requires historical residual rows",
        ));
    };
    if res.len() < 2 {
        return Err(ForecastError::InvalidParameter(
            "WLS/MinT reconciliation requires at least 2 residual observations",
        ));
    }
    for row in res {
        if row.len() != m {
            return Err(ForecastError::HierarchyMismatch(
                "every residual row must match node_names.len()",
            ));
        }
        if row.iter().any(|v| !v.is_finite()) {
            return Err(ForecastError::InvalidParameter(
                "residual matrix contains non-finite entries",
            ));
        }
    }
    Ok(res)
}
