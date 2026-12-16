#![doc = " JSON ABI entry points for `GRADE-1`: per-rule grades and the `norn-checker/grades@1`"]
#![doc = " sidecar."]

use crate::analysis::parse_proof_context;
use crate::checker::{AbiError, envelopes_or_invalid, parse_array};
use norn_checker::TenantLayer;
use norn_checker::grades::{Finding, Graded, grade_rules_with_solver, sidecar};
use norn_checker::obligations::prove::{
    LinearSolver, prove_admitted_artifact_set, prove_artifact_set_with_tenant,
};
use norn_checker::receipt::ArtifactRef;
use serde_json::{Value, json};

fn invalid(argument: &'static str, detail: impl Into<String>) -> AbiError {
    AbiError::InvalidInput {
        argument,
        detail: detail.into(),
    }
}

fn grading_with_context(
    artifacts_json: &str,
    context_json: &str,
    admitted: Option<bool>,
) -> Result<norn_checker::grades::Grading, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let context = parse_proof_context(context_json)?;
    let base = envelopes_or_invalid("context.base", &context.base)?;
    let mut solver = LinearSolver;
    let (evidence, derive) = match admitted {
        Some(true) => {
            let report = prove_admitted_artifact_set(
                &envelopes,
                &base,
                &context.registry,
                Some(&mut solver),
            );
            (report.evidence, true)
        }
        Some(false) => (Vec::new(), false),
        None => {
            let tenant = context.tenant.as_ref().map(|tenant| TenantLayer {
                tenant_id: &tenant.tenant_id,
                namespace: &tenant.namespace,
            });
            let report = prove_artifact_set_with_tenant(
                &envelopes,
                &base,
                &context.registry,
                tenant,
                Some(&mut solver),
            );
            (report.evidence, true)
        }
    };
    Ok(grade_rules_with_solver(
        &envelopes,
        &base,
        &context.registry,
        &evidence,
        derive,
        Some(&mut solver),
    ))
}

#[doc = " GRADE-1 per-rule grades for `artifacts_json`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON or undecodable artifact envelopes."]
pub fn rule_grades_json(artifacts_json: &str) -> Result<String, AbiError> {
    rule_grades_with_context_json(artifacts_json, "null")
}

#[doc = " GRADE-1 per-rule grades for `artifacts_json` with full checker context"]
#[doc = " (`base`, `registry`, `tenant`) and Ring-0 proof discharge."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON or undecodable artifact envelopes."]
pub fn rule_grades_with_context_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let grading = grading_with_context(artifacts_json, context_json, None)?;
    let document = json!({
        "grades": grading.grades.iter().map(Graded::to_json).collect::<Vec<_>>(),
        "findings": grading.findings.iter().map(Finding::to_json).collect::<Vec<_>>(),
        "checks": grading.checks,
        "refused": grading.refused(),
    });
    Ok(crate::abi_json(document))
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

#[doc = " GRADE-1: the `norn-checker/grades@1` sidecar for one check report: the grades of"]
#[doc = " `artifacts_json`, pinned to the report's `receiptSha256` and the receipt's artifact"]
#[doc = " digests. The receipt itself is never changed."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON, undecodable envelopes, a report without a receipt, or a sidecar body"]
#[doc = " outside the Norn1 canonical JSON profile."]
pub fn grades_sidecar_json(artifacts_json: &str, report_json: &str) -> Result<String, AbiError> {
    grades_sidecar_with_context_json(artifacts_json, "null", report_json)
}

#[doc = " Context-aware `GRADE-1` sidecar builder merging `context.base` + `context.registry`"]
#[doc = " and Ring-0 proof evidence."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON, undecodable envelopes, a report without a receipt, or a sidecar body"]
#[doc = " outside the Norn1 canonical JSON profile."]
pub fn grades_sidecar_with_context_json(
    artifacts_json: &str,
    context_json: &str,
    report_json: &str,
) -> Result<String, AbiError> {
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
    let admitted = report.get("admitted").and_then(Value::as_bool) == Some(true);
    let grading = grading_with_context(artifacts_json, context_json, Some(admitted))?;
    let document = sidecar(&grading, receipt, &pins).map_err(AbiError::Receipt)?;
    Ok(crate::abi_json(document))
}
