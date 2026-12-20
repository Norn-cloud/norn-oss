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

pub fn rule_grades_json(artifacts_json: &str) -> Result<String, AbiError> {
    rule_grades_with_context_json(artifacts_json, "null")
}

pub fn rule_grades_with_context_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let grading = grading_with_context(artifacts_json, context_json, None)?;
    let document = json!({
        "proofPolicy": norn_checker::grades::proof_policy(),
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

pub fn grades_sidecar_json(artifacts_json: &str, report_json: &str) -> Result<String, AbiError> {
    grades_sidecar_with_context_json(artifacts_json, "null", report_json)
}

pub fn grades_sidecar_with_context_json(
    artifacts_json: &str,
    context_json: &str,
    report_json: &str,
) -> Result<String, AbiError> {
    let report: Value =
        serde_json::from_str(report_json).map_err(|error| invalid("report", error.to_string()))?;
    let actual = crate::check_artifact_set_json(artifacts_json, context_json)?;
    let checked: Value =
        serde_json::from_str(&actual).map_err(|error| invalid("report", error.to_string()))?;
    if ["format", "receipt", "receiptSha256", "admitted"]
        .iter()
        .any(|key| report.get(*key) != checked.get(*key))
    {
        return Err(invalid(
            "report",
            "admission and receipt do not match the candidate and context",
        ));
    }
    let receipt = checked
        .get("receiptSha256")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("report", "the report has no receiptSha256"))?;
    let pins = checked
        .pointer("/receipt/artifactSet/artifacts")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("report", "the report's receipt has no artifact set"))?
        .iter()
        .map(pin)
        .collect::<Result<Vec<_>, _>>()?;
    let admitted = checked.get("admitted").and_then(Value::as_bool) == Some(true);
    let grading = grading_with_context(artifacts_json, context_json, Some(admitted))?;
    let document = sidecar(&grading, receipt, &pins).map_err(AbiError::Receipt)?;
    Ok(crate::abi_json(document))
}

#[cfg(test)]
mod tests {
    use super::grades_sidecar_json;
    use crate::check_artifact_set_json;
    use serde_json::{Value, json};

    #[test]
    fn grades_require_the_replayed_admission_input() {
        let app = concat!(
            "[",
            include_str!(
                "../../../fixtures/ir/entity-v2/artifact-set/commerce.property-types.entity.json"
            ),
            "]"
        );
        let other = include_str!("../../norn-checker/tests/fixtures/v2/treasury.json");
        let raw = check_artifact_set_json(app, "null").unwrap();
        let report: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(report["admitted"], true, "{}", report["diagnostics"]);
        let sidecar = grades_sidecar_json(app, &raw).unwrap();
        let checked: Value = serde_json::from_str(&sidecar).unwrap();
        assert_eq!(
            checked["proofPolicy"],
            report["featureReachability"]["proofPolicy"]
        );
        assert_eq!(
            checked["artifacts"],
            report["receipt"]["artifactSet"]["artifacts"]
        );
        assert!(grades_sidecar_json(other, &raw).is_err());
        let mut refused: Value =
            serde_json::from_str(&check_artifact_set_json(other, "null").unwrap()).unwrap();
        assert_eq!(refused["admitted"], false);
        refused["admitted"] = json!(true);
        assert!(grades_sidecar_json(other, &refused.to_string()).is_err());
        for (key, value) in [
            ("receiptSha256", json!("stale")),
            ("admitted", json!(false)),
            ("receipt", json!({})),
        ] {
            let mut forged = report.clone();
            forged[key] = value;
            assert!(grades_sidecar_json(app, &forged.to_string()).is_err());
        }
    }
}
