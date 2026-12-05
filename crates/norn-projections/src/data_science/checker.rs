//! Fail-closed Statistical Checker and deterministic canonical [`AnalysisReceipt`] (#20).
//!
//! Guards agent and analyst statistical studies before publication against:
//!
//! 1. **Temporal leakage** (`ASOF-KNOWLEDGE-1`: `training_knowledge_time > split_cutoff`)
//! 2. **Unhandled censoring** (right-censored observations without [`ObservationBoundsSpec`]
//!    or a survival model)
//! 3. **Insufficient `n/p` ratio** (`n < 10 * p` refusal by default)
//! 4. **Severe collinearity** (exact correlation / Gram-matrix VIF inversion, refusing `VIF > 10.0`)
//! 5. **Post-treatment collider bias** (post-treatment variables included in controls)
//! 6. **A/B Sample Ratio Mismatch (`SRM`) & missing preregistration** (exact chi-squared
//!    goodness-of-fit test refusing `p < 0.001` and missing/malformed preregistration SHA-256)
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_ir::JsonValue;

use super::censoring::ObservationBoundsSpec;
pub use super::receipt::{
    AnalysisReceipt, AnalysisVerdict, DATA_SCIENCE_CHECKER_VERSION, EvidenceLevel,
};
use super::receipt::{ReceiptDraft, finalize_receipt, finite_or_tag, hash_study_input};
use super::{invert_matrix, normalize_float, regularized_gamma_q, usize_to_f64};

/// Configurable guard thresholds for [`check_statistical_study_with_policy`].
#[derive(Debug, Clone, PartialEq)]
pub struct StatisticalAuditPolicy {
    /// Minimum required observations-per-predictor ratio `n / p` before refusal (default `10.0`).
    pub min_n_per_p_refusal: f64,
    /// Optional warning threshold for `n / p` above the refusal floor (default `20.0`).
    pub min_n_per_p_warning: f64,
    /// Maximum tolerated Variance Inflation Factor before refusal (default `10.0`).
    pub max_vif: f64,
    /// Significance threshold for A/B Sample Ratio Mismatch chi-squared refusal (default `0.001`).
    pub srm_alpha: f64,
}

impl Default for StatisticalAuditPolicy {
    fn default() -> Self {
        Self {
            min_n_per_p_refusal: 10.0,
            min_n_per_p_warning: 20.0,
            max_vif: 10.0,
            srm_alpha: 0.001,
        }
    }
}

/// Governed randomized experiment metadata audited for preregistration and SRM.
#[derive(Debug, Clone, PartialEq)]
pub struct ExperimentAuditSpec {
    /// Experiment identifier.
    pub experiment_id: String,
    /// Required 64-character lower-case hex SHA-256 preregistration commitment.
    pub preregistration_sha256: Option<String>,
    /// Observed unit counts per treatment/control arm.
    pub observed_arm_counts: Vec<usize>,
    /// Expected allocation shares per arm (positive, summing to `1.0`).
    pub expected_arm_shares: Vec<f64>,
}

/// Complete statistical study dossier audited by [`check_statistical_study`].
#[derive(Debug, Clone, PartialEq)]
pub struct StatisticalAuditInput {
    /// Stable identifier of the statistical study or model candidate.
    pub study_id: String,
    /// Optional `ASOF-KNOWLEDGE-1` split cutoff timestamp.
    pub split_cutoff: Option<i64>,
    /// Knowledge timestamps of rows included in the training/estimation split.
    pub training_knowledge_times: Vec<i64>,
    /// Count of right-censored target rows (for example, stockout days or open invoices).
    pub right_censored_count: usize,
    /// Optional declared [`ObservationBoundsSpec`] governing censored target observations.
    pub observation_bounds: Option<ObservationBoundsSpec>,
    /// `true` when the estimator is a survival/censoring-aware model.
    pub uses_survival_model: bool,
    /// Sample size `n` of the estimation dataset.
    pub sample_size: usize,
    /// Number of predictors `p` in the model.
    pub predictor_count: usize,
    /// Names of predictors corresponding to columns of `design_matrix`.
    pub predictor_names: Vec<String>,
    /// Optional `n x p` numeric design matrix used for exact Gram-matrix VIF computation.
    pub design_matrix: Vec<Vec<f64>>,
    /// Control / adjustment variables conditioned on in the study.
    pub control_variables: Vec<String>,
    /// Known post-treatment / outcome-descendant collider variables.
    pub post_treatment_variables: Vec<String>,
    /// Optional A/B or switchback experiment audit details.
    pub experiment: Option<ExperimentAuditSpec>,
}

/// Canonical machine-readable diagnostic code emitted by the Statistical Checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StatisticalCheckCode {
    /// `ASOF-KNOWLEDGE-1` violated: `knowledge_time > split_cutoff`.
    TemporalLeakage,
    /// Target has right-censored rows without observation bounds or a survival model.
    UnhandledCensoring,
    /// Declared [`ObservationBoundsSpec`] failed validation.
    InvalidObservationBounds,
    /// Sample-to-predictor ratio `n / p` fell below threshold.
    InsufficientSampleRatio,
    /// Predictor VIF exceeded threshold or correlation matrix was singular.
    SevereCollinearity,
    /// Post-treatment collider variable included in adjustment controls.
    PostTreatmentCollider,
    /// A/B experiment failed Pearson chi-squared Sample Ratio Mismatch test.
    SampleRatioMismatch,
    /// A/B experiment lacked a valid preregistration SHA-256 commitment.
    MissingPreregistration,
    /// Malformed study matrix or experiment allocation specification.
    InvalidStudySpecification,
}

impl StatisticalCheckCode {
    /// Canonical kebab-case diagnostic code string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TemporalLeakage => "ASOF-KNOWLEDGE-1:temporal-leakage",
            Self::UnhandledCensoring => "CENSORING-1:unhandled-censoring",
            Self::InvalidObservationBounds => "CENSORING-2:invalid-observation-bounds",
            Self::InsufficientSampleRatio => "POWER-1:insufficient-n-over-p",
            Self::SevereCollinearity => "COLLINEARITY-1:severe-vif",
            Self::PostTreatmentCollider => "CAUSAL-1:post-treatment-collider",
            Self::SampleRatioMismatch => "EXPERIMENT-1:sample-ratio-mismatch",
            Self::MissingPreregistration => "EXPERIMENT-2:missing-preregistration",
            Self::InvalidStudySpecification => "STUDY-1:invalid-specification",
        }
    }
}

/// Severity of a [`StatisticalFinding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FindingSeverity {
    /// Advisory warning that does not block publication.
    Warning,
    /// Fail-closed refusal preventing publication.
    Refusal,
}

impl FindingSeverity {
    /// Canonical string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Refusal => "refusal",
        }
    }
}

/// Single auditable finding emitted by the Statistical Checker.
#[derive(Debug, Clone, PartialEq)]
pub struct StatisticalFinding {
    /// Canonical diagnostic code.
    pub code: StatisticalCheckCode,
    /// Warning or fail-closed refusal severity.
    pub severity: FindingSeverity,
    /// Human-readable audit message.
    pub message: String,
    /// Measured metric value (for example, `VIF`, `n/p`, or `p`-value), if applicable.
    pub metric_value: Option<f64>,
    /// Policy threshold that was violated, if applicable.
    pub threshold: Option<f64>,
}

impl StatisticalFinding {
    /// Serialize this finding into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert(
            "code".to_owned(),
            JsonValue::String(self.code.as_str().to_owned()),
        );
        obj.insert(
            "severity".to_owned(),
            JsonValue::String(self.severity.as_str().to_owned()),
        );
        obj.insert(
            "message".to_owned(),
            JsonValue::String(self.message.clone()),
        );
        obj.insert(
            "metricValue".to_owned(),
            self.metric_value.map_or(JsonValue::Null, finite_or_tag),
        );
        obj.insert(
            "threshold".to_owned(),
            self.threshold.map_or(JsonValue::Null, finite_or_tag),
        );
        JsonValue::Object(obj)
    }
}

/// Errors returned when a study input cannot even be canonicalized or hashed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckerError {
    /// Study identifier was empty.
    EmptyStudyId,
    /// Policy thresholds were invalid.
    InvalidPolicy(&'static str),
    /// Canonical JSON serialization failed.
    Canonicalization(String),
}

impl fmt::Display for CheckerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyStudyId => write!(f, "study_id must not be empty"),
            Self::InvalidPolicy(msg) => write!(f, "invalid statistical audit policy: {msg}"),
            Self::Canonicalization(msg) => {
                write!(f, "analysis receipt canonicalization failed: {msg}")
            }
        }
    }
}

impl std::error::Error for CheckerError {}

/// Audit a statistical study with the default [`StatisticalAuditPolicy`] and
/// emit a deterministic canonical [`AnalysisReceipt`].
pub fn check_statistical_study(
    input: &StatisticalAuditInput,
) -> Result<AnalysisReceipt, CheckerError> {
    check_statistical_study_with_policy(input, &StatisticalAuditPolicy::default())
}

/// Audit a statistical study against an explicit [`StatisticalAuditPolicy`] and
/// emit a deterministic canonical [`AnalysisReceipt`].
pub fn check_statistical_study_with_policy(
    input: &StatisticalAuditInput,
    policy: &StatisticalAuditPolicy,
) -> Result<AnalysisReceipt, CheckerError> {
    if input.study_id.trim().is_empty() {
        return Err(CheckerError::EmptyStudyId);
    }
    validate_policy(policy)?;

    let study_sha256 = hash_study_input(input)?;
    let mut findings = Vec::new();

    // 1. Temporal leakage (ASOF-KNOWLEDGE-1)
    check_temporal_leakage(input, &mut findings);

    // 2. Unhandled censoring & observation bounds
    check_censoring(input, &mut findings);

    // 3. Insufficient n/p ratio
    check_sample_ratio(input, policy, &mut findings);

    // 4. Severe collinearity via exact correlation / Gram-matrix VIF inversion
    let computed_vifs = check_collinearity(input, policy, &mut findings);

    // 5. Post-treatment collider variables included as controls
    check_colliders(input, &mut findings);

    // 6. A/B Experiment Sample Ratio Mismatch & preregistration
    let (srm_chi_squared, srm_p_value) = check_experiment(input, policy, &mut findings);

    let refused = findings
        .iter()
        .any(|f| f.severity == FindingSeverity::Refusal);
    let verdict = if refused {
        AnalysisVerdict::Refused
    } else {
        AnalysisVerdict::Admitted
    };
    let evidence_level = if refused {
        EvidenceLevel::None
    } else if input.experiment.is_some() {
        EvidenceLevel::PreregisteredRandomized
    } else if input.observation_bounds.is_some() || input.uses_survival_model {
        EvidenceLevel::BoundedObservational
    } else {
        EvidenceLevel::Observational
    };

    finalize_receipt(ReceiptDraft {
        study_id: input.study_id.clone(),
        study_sha256,
        verdict,
        evidence_level,
        findings,
        computed_vifs,
        srm_chi_squared,
        srm_p_value,
    })
}

/// Exact upper-tail survival probability `P(Chi^2_df >= chi2) = Q(df / 2, chi2 / 2)`.
#[must_use]
pub fn chi_squared_survival_p_value(chi2: f64, df: usize) -> f64 {
    if !chi2.is_finite() || chi2 <= 0.0 || df == 0 {
        return 1.0;
    }
    let a = 0.5 * usize_to_f64(df);
    let x = 0.5 * chi2;
    regularized_gamma_q(a, x).clamp(0.0, 1.0)
}

fn validate_policy(policy: &StatisticalAuditPolicy) -> Result<(), CheckerError> {
    if !policy.min_n_per_p_refusal.is_finite() || policy.min_n_per_p_refusal <= 0.0 {
        return Err(CheckerError::InvalidPolicy(
            "min_n_per_p_refusal must be finite and > 0",
        ));
    }
    if !policy.min_n_per_p_warning.is_finite()
        || policy.min_n_per_p_warning < policy.min_n_per_p_refusal
    {
        return Err(CheckerError::InvalidPolicy(
            "min_n_per_p_warning must be finite and >= min_n_per_p_refusal",
        ));
    }
    if !policy.max_vif.is_finite() || policy.max_vif <= 1.0 {
        return Err(CheckerError::InvalidPolicy(
            "max_vif must be finite and > 1.0",
        ));
    }
    if !policy.srm_alpha.is_finite() || policy.srm_alpha <= 0.0 || policy.srm_alpha >= 1.0 {
        return Err(CheckerError::InvalidPolicy("srm_alpha must lie in (0, 1)"));
    }
    Ok(())
}

fn check_temporal_leakage(input: &StatisticalAuditInput, findings: &mut Vec<StatisticalFinding>) {
    let Some(cutoff) = input.split_cutoff else {
        return;
    };
    let mut leaking_count = 0_usize;
    let mut max_knowledge = cutoff;
    for &kt in &input.training_knowledge_times {
        if kt > cutoff {
            leaking_count = leaking_count.saturating_add(1);
            if kt > max_knowledge {
                max_knowledge = kt;
            }
        }
    }
    if leaking_count > 0 {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::TemporalLeakage,
            severity: FindingSeverity::Refusal,
            message: format!(
                "{leaking_count} training row(s) have knowledge_time > split_cutoff ({max_knowledge} > {cutoff})"
            ),
            metric_value: Some(usize_to_f64(leaking_count)),
            threshold: Some(0.0),
        });
    }
}

fn check_censoring(input: &StatisticalAuditInput, findings: &mut Vec<StatisticalFinding>) {
    if let Some(bounds) = &input.observation_bounds
        && let Err(err) = bounds.validate()
    {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::InvalidObservationBounds,
            severity: FindingSeverity::Refusal,
            message: err.to_string(),
            metric_value: None,
            threshold: None,
        });
    }
    if input.right_censored_count > 0
        && input.observation_bounds.is_none()
        && !input.uses_survival_model
    {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::UnhandledCensoring,
            severity: FindingSeverity::Refusal,
            message: format!(
                "target contains {} right-censored row(s) without ObservationBoundsSpec or survival model",
                input.right_censored_count
            ),
            metric_value: Some(usize_to_f64(input.right_censored_count)),
            threshold: Some(0.0),
        });
    }
}

fn check_sample_ratio(
    input: &StatisticalAuditInput,
    policy: &StatisticalAuditPolicy,
    findings: &mut Vec<StatisticalFinding>,
) {
    if input.sample_size == 0 {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::InsufficientSampleRatio,
            severity: FindingSeverity::Refusal,
            message: "sample_size must be > 0".to_owned(),
            metric_value: Some(0.0),
            threshold: Some(policy.min_n_per_p_refusal),
        });
        return;
    }
    if input.predictor_count == 0 {
        return;
    }
    let ratio = usize_to_f64(input.sample_size) / usize_to_f64(input.predictor_count);
    if ratio < policy.min_n_per_p_refusal {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::InsufficientSampleRatio,
            severity: FindingSeverity::Refusal,
            message: format!(
                "insufficient n/p ratio: n={} / p={} = {:.3} < {:.1}",
                input.sample_size, input.predictor_count, ratio, policy.min_n_per_p_refusal
            ),
            metric_value: Some(normalize_float(ratio)),
            threshold: Some(policy.min_n_per_p_refusal),
        });
    } else if ratio < policy.min_n_per_p_warning {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::InsufficientSampleRatio,
            severity: FindingSeverity::Warning,
            message: format!(
                "low n/p ratio warning: n={} / p={} = {:.3} < {:.1}",
                input.sample_size, input.predictor_count, ratio, policy.min_n_per_p_warning
            ),
            metric_value: Some(normalize_float(ratio)),
            threshold: Some(policy.min_n_per_p_warning),
        });
    }
}

fn check_collinearity(
    input: &StatisticalAuditInput,
    policy: &StatisticalAuditPolicy,
    findings: &mut Vec<StatisticalFinding>,
) -> BTreeMap<String, f64> {
    let mut vifs = BTreeMap::new();
    if input.design_matrix.is_empty() {
        return vifs;
    }
    let n = input.design_matrix.len();
    let p = input.design_matrix.first().map_or(0, Vec::len);
    if p == 0 {
        return vifs;
    }
    for row in &input.design_matrix {
        if row.len() != p || row.iter().any(|v| !v.is_finite()) {
            findings.push(StatisticalFinding {
                code: StatisticalCheckCode::InvalidStudySpecification,
                severity: FindingSeverity::Refusal,
                message: "design_matrix rows must have uniform length and finite entries"
                    .to_owned(),
                metric_value: None,
                threshold: None,
            });
            return vifs;
        }
    }
    if n < 2 {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::InvalidStudySpecification,
            severity: FindingSeverity::Refusal,
            message: "design_matrix requires at least 2 rows to compute VIF".to_owned(),
            metric_value: Some(usize_to_f64(n)),
            threshold: Some(2.0),
        });
        return vifs;
    }

    let names: Vec<String> = (0..p)
        .map(|j| {
            input
                .predictor_names
                .get(j)
                .cloned()
                .unwrap_or_else(|| format!("x{j}"))
        })
        .collect();

    if p == 1 {
        let col_var = column_centered_norm_sq(&input.design_matrix, 0);
        let vif = if col_var <= 1e-12 { f64::INFINITY } else { 1.0 };
        let name = names.first().cloned().unwrap_or_else(|| "x0".to_owned());
        vifs.insert(name.clone(), vif);
        if !vif.is_finite() || vif > policy.max_vif {
            findings.push(StatisticalFinding {
                code: StatisticalCheckCode::SevereCollinearity,
                severity: FindingSeverity::Refusal,
                message: format!("predictor `{name}` has degenerate variance (VIF = {vif})"),
                metric_value: Some(vif),
                threshold: Some(policy.max_vif),
            });
        }
        return vifs;
    }

    let (means, norms, zero_var_cols) = compute_column_stats(&input.design_matrix, p);
    if !zero_var_cols.is_empty() {
        for j in zero_var_cols {
            let name = names.get(j).cloned().unwrap_or_else(|| format!("x{j}"));
            vifs.insert(name.clone(), f64::INFINITY);
            findings.push(StatisticalFinding {
                code: StatisticalCheckCode::SevereCollinearity,
                severity: FindingSeverity::Refusal,
                message: format!("predictor `{name}` is constant (collinear with intercept)"),
                metric_value: Some(f64::INFINITY),
                threshold: Some(policy.max_vif),
            });
        }
        return vifs;
    }

    let corr = build_correlation_matrix(&input.design_matrix, &means, &norms);
    record_vifs_from_correlation(&corr, &names, policy.max_vif, &mut vifs, findings);
    vifs
}

fn compute_column_stats(matrix: &[Vec<f64>], p: usize) -> (Vec<f64>, Vec<f64>, Vec<usize>) {
    let n_f = usize_to_f64(matrix.len().max(1));
    let mut means = vec![0.0_f64; p];
    for row in matrix {
        for (j, &val) in row.iter().enumerate() {
            if let Some(m) = means.get_mut(j) {
                *m += val / n_f;
            }
        }
    }
    let mut norms = vec![0.0_f64; p];
    let mut zero_var_cols = Vec::new();
    for j in 0..p {
        let mu = means.get(j).copied().unwrap_or(0.0);
        let ss: f64 = matrix
            .iter()
            .map(|row| {
                let d = row.get(j).copied().unwrap_or(0.0) - mu;
                d * d
            })
            .sum();
        let norm = ss.sqrt();
        if norm <= 1e-12 {
            zero_var_cols.push(j);
        }
        if let Some(slot) = norms.get_mut(j) {
            *slot = norm;
        }
    }
    (means, norms, zero_var_cols)
}

fn build_correlation_matrix(matrix: &[Vec<f64>], means: &[f64], norms: &[f64]) -> Vec<Vec<f64>> {
    let p = means.len();
    let mut corr = vec![vec![0.0_f64; p]; p];
    for j in 0..p {
        let mu_j = means.get(j).copied().unwrap_or(0.0);
        let norm_j = norms.get(j).copied().unwrap_or(1.0);
        for k in j..p {
            let val = if j == k {
                1.0
            } else {
                let mu_k = means.get(k).copied().unwrap_or(0.0);
                let norm_k = norms.get(k).copied().unwrap_or(1.0);
                let dot: f64 = matrix
                    .iter()
                    .map(|row| {
                        let dj = row.get(j).copied().unwrap_or(0.0) - mu_j;
                        let dk = row.get(k).copied().unwrap_or(0.0) - mu_k;
                        dj * dk
                    })
                    .sum();
                (dot / (norm_j * norm_k)).clamp(-1.0, 1.0)
            };
            if let Some(cell) = corr.get_mut(j).and_then(|r| r.get_mut(k)) {
                *cell = val;
            }
            if let Some(cell) = corr.get_mut(k).and_then(|r| r.get_mut(j)) {
                *cell = val;
            }
        }
    }
    corr
}

fn record_vifs_from_correlation(
    corr: &[Vec<f64>],
    names: &[String],
    max_vif: f64,
    vifs: &mut BTreeMap<String, f64>,
    findings: &mut Vec<StatisticalFinding>,
) {
    if let Some(corr_inv) = invert_matrix(corr) {
        for (j, name) in names.iter().enumerate() {
            let vif = corr_inv
                .get(j)
                .and_then(|r| r.get(j))
                .copied()
                .unwrap_or(f64::INFINITY);
            let clean_vif = if vif.is_finite() {
                normalize_float(vif.max(1.0))
            } else {
                f64::INFINITY
            };
            vifs.insert(name.clone(), clean_vif);
            if !clean_vif.is_finite() || clean_vif > max_vif {
                findings.push(StatisticalFinding {
                    code: StatisticalCheckCode::SevereCollinearity,
                    severity: FindingSeverity::Refusal,
                    message: format!(
                        "predictor `{name}` exhibits severe collinearity: VIF = {clean_vif:.3} > {max_vif:.1}"
                    ),
                    metric_value: Some(clean_vif),
                    threshold: Some(max_vif),
                });
            }
        }
    } else {
        for name in names {
            vifs.insert(name.clone(), f64::INFINITY);
        }
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::SevereCollinearity,
            severity: FindingSeverity::Refusal,
            message: "design matrix correlation Gram matrix is singular (exact multicollinearity, VIF = infinity)".to_owned(),
            metric_value: Some(f64::INFINITY),
            threshold: Some(max_vif),
        });
    }
}

fn column_centered_norm_sq(matrix: &[Vec<f64>], col: usize) -> f64 {
    let n_f = usize_to_f64(matrix.len().max(1));
    let mu: f64 = matrix
        .iter()
        .map(|r| r.get(col).copied().unwrap_or(0.0))
        .sum::<f64>()
        / n_f;
    matrix
        .iter()
        .map(|r| {
            let d = r.get(col).copied().unwrap_or(0.0) - mu;
            d * d
        })
        .sum()
}

fn check_colliders(input: &StatisticalAuditInput, findings: &mut Vec<StatisticalFinding>) {
    let post: BTreeSet<&str> = input
        .post_treatment_variables
        .iter()
        .map(String::as_str)
        .collect();
    let mut bad_controls: BTreeSet<&str> = BTreeSet::new();
    for ctrl in &input.control_variables {
        if post.contains(ctrl.as_str()) {
            bad_controls.insert(ctrl.as_str());
        }
    }
    for var in bad_controls {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::PostTreatmentCollider,
            severity: FindingSeverity::Refusal,
            message: format!(
                "control variable `{var}` is a post-treatment / collider variable and must not be conditioned on"
            ),
            metric_value: None,
            threshold: None,
        });
    }
}

fn check_experiment(
    input: &StatisticalAuditInput,
    policy: &StatisticalAuditPolicy,
    findings: &mut Vec<StatisticalFinding>,
) -> (Option<f64>, Option<f64>) {
    let Some(exp) = &input.experiment else {
        return (None, None);
    };

    let valid_prereg = exp
        .preregistration_sha256
        .as_deref()
        .is_some_and(is_valid_sha256_hex);
    if !valid_prereg {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::MissingPreregistration,
            severity: FindingSeverity::Refusal,
            message: format!(
                "experiment `{}` is missing a valid 64-hex preregistration_sha256 commitment",
                exp.experiment_id
            ),
            metric_value: None,
            threshold: None,
        });
    }

    let k = exp.observed_arm_counts.len();
    if k < 2 || exp.expected_arm_shares.len() != k {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::InvalidStudySpecification,
            severity: FindingSeverity::Refusal,
            message: "experiment requires >= 2 arms with matching observed_arm_counts and expected_arm_shares".to_owned(),
            metric_value: None,
            threshold: None,
        });
        return (None, None);
    }

    let share_sum: f64 = exp.expected_arm_shares.iter().sum();
    if exp
        .expected_arm_shares
        .iter()
        .any(|&s| !s.is_finite() || s <= 0.0)
        || (share_sum - 1.0).abs() > 1e-6
    {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::InvalidStudySpecification,
            severity: FindingSeverity::Refusal,
            message: "expected_arm_shares must be strictly positive and sum to 1.0".to_owned(),
            metric_value: Some(share_sum),
            threshold: Some(1.0),
        });
        return (None, None);
    }

    let total_n: usize = exp
        .observed_arm_counts
        .iter()
        .copied()
        .fold(0_usize, usize::saturating_add);
    if total_n == 0 {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::SampleRatioMismatch,
            severity: FindingSeverity::Refusal,
            message: "experiment has zero observed arm assignments".to_owned(),
            metric_value: Some(0.0),
            threshold: Some(policy.srm_alpha),
        });
        return (None, None);
    }

    let total_f = usize_to_f64(total_n);
    let mut chi2 = 0.0_f64;
    for (&obs, &share) in exp
        .observed_arm_counts
        .iter()
        .zip(exp.expected_arm_shares.iter())
    {
        let expected = total_f * share;
        let diff = usize_to_f64(obs) - expected;
        chi2 += (diff * diff) / expected;
    }
    let df = k.saturating_sub(1);
    let p_value = chi_squared_survival_p_value(chi2, df);

    if p_value < policy.srm_alpha {
        findings.push(StatisticalFinding {
            code: StatisticalCheckCode::SampleRatioMismatch,
            severity: FindingSeverity::Refusal,
            message: format!(
                "Sample Ratio Mismatch in experiment `{}`: chi2={chi2:.4} (df={df}), p={p_value:.6e} < {:.4}",
                exp.experiment_id, policy.srm_alpha
            ),
            metric_value: Some(normalize_float(p_value)),
            threshold: Some(policy.srm_alpha),
        });
    }

    (Some(normalize_float(chi2)), Some(normalize_float(p_value)))
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
