//! Deterministic canonical [`AnalysisReceipt`] with SHA-256 commitments for
//! statistical studies audited by [`super::checker`] (#20).
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::BTreeMap;

use norn_ir::JsonValue;
use norn_ir::canonical::{canonical_json_of, domain_hash_hex};

use super::canonical_value;
use super::censoring::ObservationBoundsSpec;
use super::checker::{CheckerError, StatisticalAuditInput, StatisticalFinding};
use crate::common::{json_array, json_object, json_string};

/// Statistical checker engine identifier stamped on every [`AnalysisReceipt`].
pub const DATA_SCIENCE_CHECKER_VERSION: &str = "norn-statistical-checker/0.1.0";

const STUDY_HASH_DOMAIN: &[u8] = b"norn.analysis-study.v1\0";
const RECEIPT_HASH_DOMAIN: &[u8] = b"norn.analysis-receipt.v1\0";

/// Final admission verdict emitted on an [`AnalysisReceipt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalysisVerdict {
    /// Study passed all mandatory statistical and causal guards.
    Admitted,
    /// Study violated one or more fail-closed guards and was refused.
    Refused,
}

impl AnalysisVerdict {
    /// Canonical string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admitted => "admitted",
            Self::Refused => "refused",
        }
    }
}

/// Certified strength of evidence of an audited study.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceLevel {
    /// Refused study carries zero admissible evidence.
    None,
    /// Admitted observational model without experimental randomization.
    Observational,
    /// Admitted observational study with explicit censoring bounds or survival model.
    BoundedObservational,
    /// Admitted preregistered randomized experiment passing SRM checks.
    PreregisteredRandomized,
}

impl EvidenceLevel {
    /// Canonical string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Observational => "observational",
            Self::BoundedObservational => "bounded_observational",
            Self::PreregisteredRandomized => "preregistered_randomized",
        }
    }
}

/// Deterministic, content-addressed receipt certifying a statistical audit.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisReceipt {
    /// Audited study identifier.
    pub study_id: String,
    /// Checker engine version string.
    pub checker_version: String,
    /// Lower-case hex SHA-256 commitment of the canonical [`StatisticalAuditInput`].
    pub study_sha256: String,
    /// Final admission verdict (`Admitted` or `Refused`).
    pub verdict: AnalysisVerdict,
    /// Certified evidence level (`EvidenceLevel::None` on refusal).
    pub evidence_level: EvidenceLevel,
    /// Ordered audit findings (empty on a clean admitted study).
    pub findings: Vec<StatisticalFinding>,
    /// Computed Variance Inflation Factors keyed by predictor name.
    pub computed_vifs: BTreeMap<String, f64>,
    /// Pearson chi-squared statistic for A/B SRM, when an experiment was audited.
    pub srm_chi_squared: Option<f64>,
    /// Upper-tail chi-squared p-value for A/B SRM, when an experiment was audited.
    pub srm_p_value: Option<f64>,
    /// Lower-case hex SHA-256 commitment over this canonical receipt payload.
    pub receipt_sha256: String,
}

impl AnalysisReceipt {
    /// Serialize this receipt into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut obj = self.payload_json_map();
        obj.insert(
            "receiptSha256".to_owned(),
            JsonValue::String(self.receipt_sha256.clone()),
        );
        JsonValue::Object(obj)
    }

    /// Render the canonical JSON string representation of this receipt.
    pub fn canonical_json(&self) -> Result<String, CheckerError> {
        let bytes = canonical_json_of(&self.to_json())
            .map_err(|err| CheckerError::Canonicalization(err.to_string()))?;
        String::from_utf8(bytes).map_err(|err| CheckerError::Canonicalization(err.to_string()))
    }

    fn payload_json_map(&self) -> BTreeMap<String, JsonValue> {
        [
            ("studyId", json_string(&self.study_id)),
            ("checkerVersion", json_string(&self.checker_version)),
            ("studySha256", json_string(&self.study_sha256)),
            ("verdict", json_string(self.verdict.as_str())),
            ("evidenceLevel", json_string(self.evidence_level.as_str())),
            (
                "findings",
                json_array(self.findings.iter().map(StatisticalFinding::to_json)),
            ),
            (
                "computedVifs",
                JsonValue::Object(
                    self.computed_vifs
                        .iter()
                        .map(|(k, &v)| (k.clone(), finite_or_tag(v)))
                        .collect(),
                ),
            ),
            (
                "srmChiSquared",
                self.srm_chi_squared.map_or(JsonValue::Null, finite_or_tag),
            ),
            (
                "srmPValue",
                self.srm_p_value.map_or(JsonValue::Null, finite_or_tag),
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect()
    }
}

pub(super) fn hash_study_input(input: &StatisticalAuditInput) -> Result<String, CheckerError> {
    let study_json = study_input_to_json(input);
    domain_hash_hex(STUDY_HASH_DOMAIN, &study_json)
        .map_err(|err| CheckerError::Canonicalization(err.to_string()))
}

pub(super) fn finalize_receipt(
    mut receipt: AnalysisReceipt,
) -> Result<AnalysisReceipt, CheckerError> {
    let payload = JsonValue::Object(receipt.payload_json_map());
    receipt.receipt_sha256 = domain_hash_hex(RECEIPT_HASH_DOMAIN, &payload)
        .map_err(|err| CheckerError::Canonicalization(err.to_string()))?;
    Ok(receipt)
}

pub(super) fn finite_or_tag(v: f64) -> JsonValue {
    if v.is_finite() {
        JsonValue::Number(canonical_value(v))
    } else if v.is_sign_positive() {
        JsonValue::String("infinity".to_owned())
    } else if v.is_sign_negative() {
        JsonValue::String("-infinity".to_owned())
    } else {
        JsonValue::String("nan".to_owned())
    }
}

fn string_array(items: &[String]) -> JsonValue {
    json_array(items.iter().map(json_string))
}

fn experiment_to_json(exp: &super::checker::ExperimentAuditSpec) -> JsonValue {
    json_object([
        ("experimentId", json_string(&exp.experiment_id)),
        (
            "preregistrationSha256",
            exp.preregistration_sha256
                .as_deref()
                .map_or(JsonValue::Null, json_string),
        ),
        (
            "observedArmCounts",
            json_array(
                exp.observed_arm_counts
                    .iter()
                    .map(|c| json_string(c.to_string())),
            ),
        ),
        (
            "expectedArmShares",
            json_array(exp.expected_arm_shares.iter().copied().map(finite_or_tag)),
        ),
    ])
}

fn study_input_to_json(input: &StatisticalAuditInput) -> JsonValue {
    json_object([
        ("studyId", json_string(&input.study_id)),
        (
            "splitCutoff",
            input
                .split_cutoff
                .map_or(JsonValue::Null, |v| json_string(v.to_string())),
        ),
        (
            "trainingKnowledgeTimes",
            json_array(
                input
                    .training_knowledge_times
                    .iter()
                    .map(|v| json_string(v.to_string())),
            ),
        ),
        (
            "rightCensoredCount",
            json_string(input.right_censored_count.to_string()),
        ),
        (
            "observationBounds",
            input
                .observation_bounds
                .as_ref()
                .map_or(JsonValue::Null, ObservationBoundsSpec::to_json),
        ),
        (
            "usesSurvivalModel",
            JsonValue::Bool(input.uses_survival_model),
        ),
        ("sampleSize", json_string(input.sample_size.to_string())),
        (
            "predictorCount",
            json_string(input.predictor_count.to_string()),
        ),
        ("predictorNames", string_array(&input.predictor_names)),
        (
            "designMatrix",
            json_array(
                input
                    .design_matrix
                    .iter()
                    .map(|row| json_array(row.iter().copied().map(finite_or_tag))),
            ),
        ),
        ("controlVariables", string_array(&input.control_variables)),
        (
            "postTreatmentVariables",
            string_array(&input.post_treatment_variables),
        ),
        (
            "experiment",
            input
                .experiment
                .as_ref()
                .map_or(JsonValue::Null, experiment_to_json),
        ),
    ])
}
