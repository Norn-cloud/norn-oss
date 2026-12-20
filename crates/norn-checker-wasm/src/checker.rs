use std::collections::BTreeSet;
use std::fmt;

use norn_checker::receipt::{CHECKER_VERSION, EXPR_PROFILE, RECEIPT_FORMAT};
use norn_checker::{
    DIAGNOSTICS_FORMAT, Diagnostic, EntityArtifactSetContext, TenantLayer, declared_lifecycles,
    decode_artifact_json, diagnostics_to_json,
};
use norn_ir::{ArtifactEnvelope, ExtensionNamespace, PropertyTypeName, ResourceLimitProfile};
use serde::Deserialize;
use serde_json::{Value, json};

mod admission;
pub use admission::check_artifact_set_json;
#[cfg(not(target_arch = "wasm32"))]
pub use admission::check_artifact_set_with_obligations_json;

pub const ABI_VERSION: &str = "norn-checker-abi/2";

pub const CHECK_FORMAT: &str = "norn-checker-abi/check@1";

pub const RUNTIME_VALUE_FORMAT: &str = "norn-checker-abi/runtime-value@1";

pub const RESTATEMENT_FORMAT: &str = "norn-checker-abi/restatement@1";

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AbiError {
    InvalidInput {
        argument: &'static str,
        detail: String,
    },
    Receipt(String),
}

impl fmt::Display for AbiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput { argument, detail } => write!(f, "invalid {argument}: {detail}"),
            Self::Receipt(detail) => write!(f, "no receipt could be issued: {detail}"),
        }
    }
}

impl std::error::Error for AbiError {}

fn invalid(argument: &'static str, detail: impl Into<String>) -> AbiError {
    AbiError::InvalidInput {
        argument,
        detail: detail.into(),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContextInput {
    #[serde(default)]
    base: Vec<Value>,
    #[serde(default)]
    registry: BTreeSet<PropertyTypeName>,
    #[serde(default)]
    tenant: Option<TenantInput>,
    #[serde(default)]
    limits: Option<ResourceLimitProfile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TenantInput {
    pub(crate) tenant_id: String,
    pub(crate) namespace: ExtensionNamespace,
}

fn parse_json(argument: &'static str, text: &str) -> Result<Value, AbiError> {
    serde_json::from_str(text).map_err(|error| invalid(argument, error.to_string()))
}

fn parse_context(text: &str) -> Result<ContextInput, AbiError> {
    decode_context(parse_json("context", text)?)
}

fn decode_context(value: Value) -> Result<ContextInput, AbiError> {
    match value {
        Value::Null => Ok(ContextInput::default()),
        value @ (Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_)) => {
            serde_json::from_value(value).map_err(|error| invalid("context", error.to_string()))
        }
    }
}

fn decode_envelopes(values: &[Value]) -> Result<Vec<ArtifactEnvelope>, Vec<Diagnostic>> {
    let mut envelopes = Vec::with_capacity(values.len());
    let mut findings = Vec::new();
    for value in values {
        match decode_artifact_json(value) {
            Ok(envelope) => envelopes.push(envelope),
            Err(legacy) => findings.extend(
                legacy
                    .into_iter()
                    .map(|diagnostic| Diagnostic::from_legacy_in(diagnostic, value)),
            ),
        }
    }
    if findings.is_empty() {
        Ok(envelopes)
    } else {
        Err(findings)
    }
}

pub(crate) fn parse_array(argument: &'static str, text: &str) -> Result<Vec<Value>, AbiError> {
    match parse_json(argument, text)? {
        Value::Array(values) => Ok(values),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_) => {
            Err(invalid(
                argument,
                "expected a JSON array of artifact envelopes",
            ))
        }
    }
}

pub(crate) fn envelopes_or_invalid(
    argument: &'static str,
    values: &[Value],
) -> Result<Vec<ArtifactEnvelope>, AbiError> {
    decode_envelopes(values).map_err(|findings| {
        invalid(
            argument,
            format!(
                "an element is not a decodable artifact envelope: {}",
                diagnostics_to_json(&findings)
            ),
        )
    })
}

pub fn lifecycle_diagrams_json(artifacts_json: &str) -> Result<String, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let diagrams: Vec<Value> = declared_lifecycles(&envelopes)
        .iter()
        .map(|declared| {
            let states: Vec<&str> = declared.states.iter().map(String::as_str).collect();
            json!({
                "type": declared.object_type.as_str(),
                "artifactId": declared.artifact_id,
                "property": declared.lifecycle.property.as_str(),
                "mermaid": norn_projections::lifecycle_state_diagram(&states, &declared.lifecycle),
            })
        })
        .collect();
    Ok(crate::abi_json(Value::Array(diagrams)))
}

pub fn feature_reachability_json(artifacts_json: &str) -> Result<String, AbiError> {
    feature_reachability_with_context_json(artifacts_json, "{}")
}

pub fn feature_reachability_with_context_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let admission = check_artifact_set_json(artifacts_json, context_json)?;
    let report: Value = serde_json::from_str(&admission)
        .map_err(|error| invalid("artifacts", error.to_string()))?;
    let features = report
        .get("featureReachability")
        .cloned()
        .ok_or_else(|| invalid("artifacts", "checker response omitted feature reachability"))?;
    Ok(crate::abi_json(features))
}

pub(crate) fn feature_reachability_for_admission(
    envelopes: &[ArtifactEnvelope],
    admitted: bool,
    receipt_sha256: &str,
    artifact_set: &norn_checker::ArtifactSetRef,
) -> String {
    let mut report = norn_checker::analyze_feature_reachability(envelopes);
    let status = if !admitted {
        "admission_refused"
    } else if norn_checker::validate_feature_reachability_certificate(envelopes, &report).is_ok() {
        "structural_with_unknown_semantics"
    } else {
        "certificate_rejected"
    };
    if status != "structural_with_unknown_semantics" {
        report = json!({
            "format": norn_checker::FEATURE_REACHABILITY_FORMAT,
            "proofPolicy": norn_checker::grades::proof_policy(),
            "featureCount": 0, "features": [], "actionCount": 0, "actions": [],
            "semanticCoverage": "unknown", "uncoveredSurfaces": [status],
        });
    }
    if let Some(object) = report.as_object_mut() {
        object.insert("status".to_owned(), json!(status));
        object.insert(
            "certificateReplayed".to_owned(),
            json!(status == "structural_with_unknown_semantics"),
        );
        object.insert("admitted".to_owned(), json!(admitted));
        object.insert("admissionReceiptSha256".to_owned(), json!(receipt_sha256));
        object.insert(
            "inputBinding".to_owned(),
            json!({
                "profile": "norn1",
                "artifactSetSha256": artifact_set.sha256,
                "artifacts": artifact_set.artifacts.iter().map(|artifact| json!({"artifactId": artifact.artifact_id, "version": artifact.version, "sha256": artifact.sha256})).collect::<Vec<_>>(),
                "base": artifact_set.base.iter().map(|artifact| json!({"artifactId": artifact.artifact_id, "version": artifact.version, "sha256": artifact.sha256})).collect::<Vec<_>>(),
            }),
        );
    }
    crate::abi_json(report)
}

pub fn canonical_runtime_value_json(text: &str) -> Result<String, AbiError> {
    let invalid = |detail: String| AbiError::InvalidInput {
        argument: "value",
        detail,
    };
    let value =
        norn_ir::RuntimeValue::from_json_text(text).map_err(|error| invalid(error.to_string()))?;
    let canonical = value
        .canonical_json()
        .map_err(|error| invalid(error.to_string()))?;
    let sha256 = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&canonical);
    let canonical = String::from_utf8(canonical).map_err(|error| invalid(error.to_string()))?;
    Ok(crate::abi_json(json!({
        "format": RUNTIME_VALUE_FORMAT,
        "canonical": canonical,
        "sha256": sha256,
    })))
}

fn unsupported_json(unsupported: &norn_checker::tool_ports::Unsupported) -> Value {
    json!({
        "code": unsupported.reason.code(),
        "path": unsupported.path,
        "message": unsupported.reason.to_string(),
    })
}

pub fn tool_port_json(schema_json: &str) -> Result<String, AbiError> {
    let schema = parse_json("schemaJson", schema_json)?;
    let body = match norn_checker::tool_ports::ports_from_schema(&schema) {
        Ok(port) => json!({"format": TOOL_PORT_FORMAT, "ok": true, "port": port.to_json()}),
        Err(unsupported) => {
            json!({"format": TOOL_PORT_FORMAT, "ok": false, "refusal": unsupported_json(&unsupported)})
        }
    };
    Ok(crate::abi_json(body))
}

pub fn tool_edge_json(
    source_schema_json: &str,
    target_schema_json: &str,
) -> Result<String, AbiError> {
    use norn_checker::tool_ports::{edge_refusal, ports_from_schema};
    let source = parse_json("sourceSchemaJson", source_schema_json)?;
    let target = parse_json("targetSchemaJson", target_schema_json)?;
    let lowered = |schema: &Value, side: &str| {
        ports_from_schema(schema).map_err(|unsupported| {
            json!({
                "code": unsupported.reason.code(),
                "path": unsupported.path,
                "message": unsupported.reason.to_string(),
                "side": side,
            })
        })
    };
    let body = match (lowered(&source, "source"), lowered(&target, "target")) {
        (Err(refusal), _) | (_, Err(refusal)) => {
            json!({"format": TOOL_EDGE_FORMAT, "ok": false, "refusal": refusal})
        }
        (Ok(source), Ok(target)) => match edge_refusal(&source, &target) {
            None => json!({"format": TOOL_EDGE_FORMAT, "ok": true}),
            Some(refusal) => json!({"format": TOOL_EDGE_FORMAT, "ok": false, "refusal": {
                "code": refusal.code, "path": refusal.path,
                "expected": refusal.expected, "found": refusal.found,
            }}),
        },
    };
    Ok(crate::abi_json(body))
}

const TOOL_PORT_FORMAT: &str = "norn-checker-abi/tool-port@1";
const TOOL_EDGE_FORMAT: &str = "norn-checker-abi/tool-edge@1";

pub fn rule_closure_json(artifacts_json: &str, artifact_id: &str) -> Result<String, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = decode_envelopes(&artifacts).map_err(|findings| {
        invalid(
            "artifacts",
            findings
                .iter()
                .map(|finding| finding.message.as_str())
                .collect::<Vec<_>>()
                .join("; "),
        )
    })?;
    Ok(crate::abi_json(
        match norn_checker::rule_closure(&envelopes, &[], artifact_id) {
            Ok(closure) => json!({
                "resolved": true,
                "closureDigest": closure.digest,
                "subDecisions": closure
                    .sub_decisions
                    .iter()
                    .map(|(key, artifact)| {
                        (
                            (*key).to_owned(),
                            json!({ "artifactId": artifact.artifact_id, "version": artifact.version }),
                        )
                    })
                    .collect::<serde_json::Map<_, _>>(),
            }),
            Err(refusal) => json!({ "resolved": false, "refusal": refusal.to_string() }),
        },
    ))
}

#[must_use]
pub fn version_json() -> String {
    crate::abi_json(json!({
        "abi": ABI_VERSION,
        "crateVersion": env!("CARGO_PKG_VERSION"),
        "checkerVersion": CHECKER_VERSION,
        "diagnosticsFormat": DIAGNOSTICS_FORMAT,
        "receiptFormat": RECEIPT_FORMAT,
        "exprProfile": EXPR_PROFILE,
    }))
}

#[cfg(test)]
mod feature_reachability_tests {
    use super::check_artifact_set_json;
    use serde_json::{Value, json};

    #[test]
    fn refused_admission_is_reflected_in_feature_report() {
        let artifacts = json!([{
            "irVersion": "0.1",
            "artifactId": "test.action",
            "kind": "action",
            "namespace": "test",
            "name": "action",
            "version": "1.0.0",
            "lifecycle": "draft",
            "scope": {"orgId": "org", "environmentId": "dev"},
            "dependencies": [],
            "provenance": {"source": "authoring_sdk"},
            "payload": {"actionId": "test.action"}
        }]);
        let report: Value =
            serde_json::from_str(&check_artifact_set_json(&artifacts.to_string(), "{}").unwrap())
                .unwrap();
        assert_eq!(report["admitted"], false);
        assert_eq!(report["featureReachability"]["admitted"], false);
        assert_eq!(report["featureReachability"]["status"], "admission_refused");
    }
}
