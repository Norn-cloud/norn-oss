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
        let mut obj = BTreeMap::new();
        obj.insert(
            "studyId".to_owned(),
            JsonValue::String(self.study_id.clone()),
        );
        obj.insert(
            "checkerVersion".to_owned(),
            JsonValue::String(self.checker_version.clone()),
        );
        obj.insert(
            "studySha256".to_owned(),
            JsonValue::String(self.study_sha256.clone()),
        );
        obj.insert(
            "verdict".to_owned(),
            JsonValue::String(self.verdict.as_str().to_owned()),
        );
        obj.insert(
            "evidenceLevel".to_owned(),
            JsonValue::String(self.evidence_level.as_str().to_owned()),
        );
        obj.insert(
            "findings".to_owned(),
            JsonValue::Array(
                self.findings
                    .iter()
                    .map(StatisticalFinding::to_json)
                    .collect(),
            ),
        );
        obj.insert(
            "computedVifs".to_owned(),
            JsonValue::Object(
                self.computed_vifs
                    .iter()
                    .map(|(k, &v)| (k.clone(), finite_or_tag(v)))
                    .collect(),
            ),
        );
        obj.insert(
            "srmChiSquared".to_owned(),
            self.srm_chi_squared.map_or(JsonValue::Null, finite_or_tag),
        );
        obj.insert(
            "srmPValue".to_owned(),
            self.srm_p_value.map_or(JsonValue::Null, finite_or_tag),
        );
        obj
    }
}

pub(super) fn hash_study_input(input: &StatisticalAuditInput) -> Result<String, CheckerError> {
    let study_json = study_input_to_json(input);
    domain_hash_hex(STUDY_HASH_DOMAIN, &study_json)
        .map_err(|err| CheckerError::Canonicalization(err.to_string()))
}

pub(super) struct ReceiptDraft {
    pub(super) study_id: String,
    pub(super) study_sha256: String,
    pub(super) verdict: AnalysisVerdict,
    pub(super) evidence_level: EvidenceLevel,
    pub(super) findings: Vec<StatisticalFinding>,
    pub(super) computed_vifs: BTreeMap<String, f64>,
    pub(super) srm_chi_squared: Option<f64>,
    pub(super) srm_p_value: Option<f64>,
}

pub(super) fn finalize_receipt(draft: ReceiptDraft) -> Result<AnalysisReceipt, CheckerError> {
    let mut receipt = AnalysisReceipt {
        study_id: draft.study_id,
        checker_version: DATA_SCIENCE_CHECKER_VERSION.to_owned(),
        study_sha256: draft.study_sha256,
        verdict: draft.verdict,
        evidence_level: draft.evidence_level,
        findings: draft.findings,
        computed_vifs: draft.computed_vifs,
        srm_chi_squared: draft.srm_chi_squared,
        srm_p_value: draft.srm_p_value,
        receipt_sha256: String::new(),
    };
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
    JsonValue::Array(items.iter().map(|s| JsonValue::String(s.clone())).collect())
}

fn experiment_to_json(exp: &super::checker::ExperimentAuditSpec) -> JsonValue {
    let mut e = BTreeMap::new();
    e.insert(
        "experimentId".to_owned(),
        JsonValue::String(exp.experiment_id.clone()),
    );
    e.insert(
        "preregistrationSha256".to_owned(),
        exp.preregistration_sha256
            .as_ref()
            .map_or(JsonValue::Null, |s| JsonValue::String(s.clone())),
    );
    e.insert(
        "observedArmCounts".to_owned(),
        JsonValue::Array(
            exp.observed_arm_counts
                .iter()
                .map(|c| JsonValue::String(c.to_string()))
                .collect(),
        ),
    );
    e.insert(
        "expectedArmShares".to_owned(),
        JsonValue::Array(
            exp.expected_arm_shares
                .iter()
                .copied()
                .map(finite_or_tag)
                .collect(),
        ),
    );
    JsonValue::Object(e)
}

fn study_input_to_json(input: &StatisticalAuditInput) -> JsonValue {
    let mut obj = BTreeMap::new();
    obj.insert(
        "studyId".to_owned(),
        JsonValue::String(input.study_id.clone()),
    );
    obj.insert(
        "splitCutoff".to_owned(),
        input
            .split_cutoff
            .map_or(JsonValue::Null, |v| JsonValue::String(v.to_string())),
    );
    obj.insert(
        "trainingKnowledgeTimes".to_owned(),
        JsonValue::Array(
            input
                .training_knowledge_times
                .iter()
                .map(|v| JsonValue::String(v.to_string()))
                .collect(),
        ),
    );
    obj.insert(
        "rightCensoredCount".to_owned(),
        JsonValue::String(input.right_censored_count.to_string()),
    );
    obj.insert(
        "observationBounds".to_owned(),
        input
            .observation_bounds
            .as_ref()
            .map_or(JsonValue::Null, ObservationBoundsSpec::to_json),
    );
    obj.insert(
        "usesSurvivalModel".to_owned(),
        JsonValue::Bool(input.uses_survival_model),
    );
    obj.insert(
        "sampleSize".to_owned(),
        JsonValue::String(input.sample_size.to_string()),
    );
    obj.insert(
        "predictorCount".to_owned(),
        JsonValue::String(input.predictor_count.to_string()),
    );
    obj.insert(
        "predictorNames".to_owned(),
        string_array(&input.predictor_names),
    );
    obj.insert(
        "designMatrix".to_owned(),
        JsonValue::Array(
            input
                .design_matrix
                .iter()
                .map(|row| JsonValue::Array(row.iter().copied().map(finite_or_tag).collect()))
                .collect(),
        ),
    );
    obj.insert(
        "controlVariables".to_owned(),
        string_array(&input.control_variables),
    );
    obj.insert(
        "postTreatmentVariables".to_owned(),
        string_array(&input.post_treatment_variables),
    );
    obj.insert(
        "experiment".to_owned(),
        input
            .experiment
            .as_ref()
            .map_or(JsonValue::Null, experiment_to_json),
    );
    JsonValue::Object(obj)
}
