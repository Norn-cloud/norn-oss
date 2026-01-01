//! JSON ABI entry points for `GRADE-1`: per-rule grades and the `norn-checker/grades@1`
//! sidecar.

use crate::checker::{AbiError, envelopes_or_invalid, parse_array};
use norn_checker::grades::{Finding, Graded, grade_rules, sidecar};
use norn_checker::receipt::ArtifactRef;
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn invalid(argument: &'static str, detail: impl Into<String>) -> AbiError {
    AbiError::InvalidInput {
        argument,
        detail: detail.into(),
    }
}

fn grading(artifacts_json: &str) -> Result<norn_checker::grades::Grading, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    Ok(grade_rules(&envelopes, &BTreeSet::new(), &[]))
}

/// GRADE-1: every rule's grade in `artifacts_json`, unpinned, for explanations:
/// `{"grades", "findings", "refused"}`.
///
/// # Errors
///
/// Invalid JSON or undecodable artifact envelopes.
pub fn rule_grades_json(artifacts_json: &str) -> Result<String, AbiError> {
    let grading = grading(artifacts_json)?;
    let document = json!({
        "grades": grading.grades.iter().map(Graded::to_json).collect::<Vec<_>>(),
        "findings": grading.findings.iter().map(Finding::to_json).collect::<Vec<_>>(),
        "refused": grading.refused(),
    });
    serde_json::to_string(&document).map_err(|error| AbiError::Receipt(error.to_string()))
}

fn pin(value: &Value) -> Result<ArtifactRef, AbiError> {
    let field = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| invalid("report", format!("an artifact pin lacks `{key}`")))
    };
    Ok(ArtifactRef {
        artifact_id: field("artifactId")?,
        version: field("version")?,
        sha256: field("sha256")?,
    })
}

/// GRADE-1: the `norn-checker/grades@1` sidecar for one check report: the grades of
/// `artifacts_json`, pinned to the report's `receiptSha256` and the receipt's artifact
/// digests. The receipt itself is never changed.
///
/// # Errors
///
/// Invalid JSON, undecodable envelopes, a report without a receipt, or a sidecar body
/// outside the Norn1 canonical JSON profile.
pub fn grades_sidecar_json(artifacts_json: &str, report_json: &str) -> Result<String, AbiError> {
    let report: Value =
        serde_json::from_str(report_json).map_err(|error| invalid("report", error.to_string()))?;
    let receipt = report
        .get("receiptSha256")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("report", "the report has no receiptSha256"))?;
    let pins = report
        .pointer("/receipt/artifactSet/artifacts")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("report", "the report's receipt has no artifact set"))?
        .iter()
        .map(pin)
        .collect::<Result<Vec<_>, _>>()?;
    let grading = grading(artifacts_json)?;
    let document =
        sidecar(&grading, receipt, &pins).map_err(|error| AbiError::Receipt(error.to_string()))?;
    serde_json::to_string(&document).map_err(|error| AbiError::Receipt(error.to_string()))
}
