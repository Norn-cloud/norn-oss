#![doc = " The checker ABI proper: every function that needs the checker (the default `checker`"]
#![doc = " feature). The crate root re-exports all of it, so paths are unchanged."]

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

#[doc = " The ABI version [`version_json`] reports. A change to a function's"]
#[doc = " arguments or to an output document's fields is a new version."]
pub const ABI_VERSION: &str = "norn-checker-abi/2";

#[doc = " Format tag of the [`check_artifact_set_json`] document."]
pub const CHECK_FORMAT: &str = "norn-checker-abi/check@1";

#[doc = " Format tag of the [`canonical_runtime_value_json`] document."]
pub const RUNTIME_VALUE_FORMAT: &str = "norn-checker-abi/runtime-value@1";

#[doc = " Format tag of the [`restate_question_json`] and [`restate_dashboard_json`]"]
#[doc = " documents."]
pub const RESTATEMENT_FORMAT: &str = "norn-checker-abi/restatement@1";

#[doc = " Invalid input to an ABI function."]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AbiError {
    #[doc = " An argument is not JSON of the expected shape."]
    InvalidInput {
        #[doc = " The argument's name."]
        argument: &'static str,
        #[doc = " What is wrong with it."]
        detail: String,
    },
    #[doc = " The checker could not issue a receipt (a value outside the Norn1"]
    #[doc = " canonical JSON profile, for example nested too deeply)."]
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

#[doc = " The `context` argument of [`check_artifact_set_json`]."]
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContextInput {
    #[doc = " The installed, read-only base layer (artifact envelopes)."]
    #[serde(default)]
    base: Vec<Value>,
    #[doc = " Registry (Norn Core) value type names a `ref` may name."]
    #[serde(default)]
    registry: BTreeSet<PropertyTypeName>,
    #[doc = " Present when the artifacts are a tenant layer."]
    #[serde(default)]
    tenant: Option<TenantInput>,
    #[doc = " The resource-limit profile; `norn.limits/1` when absent."]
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

#[doc = " The envelopes of a JSON array, or the findings of every element that is"]
#[doc = " not a decodable envelope."]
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

#[doc = " `argument` as envelopes; an element that does not decode is invalid"]
#[doc = " input."]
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

#[doc = " Render every lifecycle the `EntityIR` v2 object types in `artifacts_json`"]
#[doc = " declare as a Mermaid `stateDiagram-v2`"]
#[doc = " (`norn_projections::lifecycle_state_diagram`)."]
#[doc = ""]
#[doc = " Returns a JSON array of `{\"type\", \"artifactId\", \"property\", \"mermaid\"}` in"]
#[doc = " artifact then declaration order. Artifacts that are not `EntityIR` v2"]
#[doc = " object types are skipped; this is a projection, so check the set first"]
#[doc = " ([`check_artifact_set_json`]) for findings."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`AbiError`] when `artifacts_json` is not a JSON array of decodable"]
#[doc = " artifact envelopes."]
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

#[doc = " The exact runtime value (`norn_ir::RuntimeValue`) of one JSON"]
#[doc = " document: its Norn1 canonical text and Norn1 hash. Numbers are exact"]
#[doc = " decimals (96-bit, scale <= 28) parsed from their token text, so the same"]
#[doc = " input gives byte-identical output natively and on `wasm32`; JavaScript"]
#[doc = " callers pass the raw JSON text, never a parsed `number`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`AbiError::InvalidInput`] for text that is not JSON or holds a number"]
#[doc = " outside the exact decimal range (never rounded)."]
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

#[doc = " A gateway tool schema as a Norn port type:"]
#[doc = " `{format: \"norn-checker-abi/tool-port@1\", ok: true, port}` or"]
#[doc = " `{…, ok: false, refusal: {code, path, message}}`. See"]
#[doc = " [`norn_checker::tool_ports::ports_from_schema`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`AbiError::InvalidInput`] when `schemaJson` is not JSON."]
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

#[doc = " Whether an edge from a port of `sourceSchemaJson` into a port of"]
#[doc = " `targetSchemaJson` checks: `{format: \"norn-checker-abi/tool-edge@1\", ok}`"]
#[doc = " with `refusal: {code, path, expected, found}` on a mismatch, or"]
#[doc = " `refusal: {code, path, message, side}` when either schema has no port type."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`AbiError::InvalidInput`] when either argument is not JSON."]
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

#[doc = " The sub-decision closure of the rule `artifact_id` in `artifacts_json`"]
#[doc = " (`norn_checker::rule_closure`, the closure admission bounds), for an"]
#[doc = " offline evaluator that holds the same envelopes."]
#[doc = ""]
#[doc = " Returns `{\"resolved\": true, \"closureDigest\", \"subDecisions\": {key:"]
#[doc = " {\"artifactId\", \"version\"}}}`, or `{\"resolved\": false, \"refusal\"}` when"]
#[doc = " the closure is absent, ambiguous, skewed, cyclic or over its bounds."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`AbiError`] when `artifacts_json` is not a JSON array of decodable"]
#[doc = " artifact envelopes."]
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

#[doc = " The ABI and the formats and profiles it speaks, as JSON:"]
#[doc = " `{\"abi\", \"crateVersion\", \"checkerVersion\", \"diagnosticsFormat\","]
#[doc = " \"receiptFormat\", \"exprProfile\"}`."]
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
