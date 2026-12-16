#![doc = " Shared JSON-shape, field, and diagnostic helpers for envelope validators."]

use std::collections::BTreeMap;

use norn_ir::{Diagnostic, DiagnosticRemediation, DiagnosticSeverity, JsonValue};

pub(super) fn identifier_too_long(
    member: &str,
    actual_bytes: usize,
    max_bytes: usize,
    path: impl Into<String>,
    artifact_id: Option<&str>,
) -> Diagnostic {
    invalid_diagnostic(
        crate::codes::IDENTIFIER_TOO_LONG,
        format!(
            "{member} is {actual_bytes} UTF-8 bytes; the admission limit is {max_bytes}. Rename it before installing updated definitions"
        ),
        path,
        artifact_id,
    )
}

#[doc = " Validate an optional `proposal` metadata object on an artifact payload."]
pub fn validate_proposal_metadata(
    value: &JsonValue,
    path: impl Into<String>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
    code: &str,
) {
    let path = path.into();
    let Some(proposal) = expect_object(value, path.clone(), diagnostics, artifact_id, code) else {
        return;
    };
    require_literal_field(
        proposal,
        "mode",
        &["preview"],
        format!("{path}.mode"),
        diagnostics,
        artifact_id,
        code,
    );
    require_literal_field(
        proposal,
        "proposedBy",
        &["agent", "user"],
        format!("{path}.proposedBy"),
        diagnostics,
        artifact_id,
        code,
    );
    for field in ["rationale", "sourceArtifactId"] {
        validate_optional_non_empty_json_field(
            proposal,
            field,
            format!("{path}.{field}"),
            diagnostics,
            artifact_id,
            code,
        );
    }
}

#[doc = " Require `value` to be a JSON object map, recording a diagnostic otherwise."]
pub fn expect_object<'a>(
    value: &'a JsonValue,
    path: impl Into<String>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
    code: &str,
) -> Option<&'a BTreeMap<String, JsonValue>> {
    if let JsonValue::Object(object) = value {
        Some(object)
    } else {
        diagnostics.push(invalid_diagnostic(
            code,
            "value must be an object",
            path,
            artifact_id,
        ));
        None
    }
}

#[doc = " Require `field` to be a string matching one of `allowed`."]
pub fn require_literal_field(
    object: &BTreeMap<String, JsonValue>,
    field: &str,
    allowed: &[&str],
    path: impl Into<String>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
    code: &str,
) {
    match object.get(field) {
        Some(JsonValue::String(value)) if allowed.contains(&value.as_str()) => {}
        _ => diagnostics.push(invalid_diagnostic(
            code,
            format!("{field} must be one of {}", allowed.join(", ")),
            path,
            artifact_id,
        )),
    }
}

#[doc = " Require `field` to be a non-empty string."]
pub fn require_non_empty_field(
    object: &BTreeMap<String, JsonValue>,
    field: &str,
    path: impl Into<String>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
    code: &str,
) {
    match object.get(field) {
        Some(JsonValue::String(value)) if !value.trim().is_empty() => {}
        _ => diagnostics.push(invalid_diagnostic(
            code,
            format!("{field} must be a non-empty string"),
            path,
            artifact_id,
        )),
    }
}

#[doc = " Validate an optional string field is non-empty when present."]
pub fn validate_optional_non_empty_json_field(
    object: &BTreeMap<String, JsonValue>,
    field: &str,
    path: impl Into<String>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
    code: &str,
) {
    if let Some(value) = object.get(field)
        && !matches!(value, JsonValue::String(text) if !text.trim().is_empty())
    {
        diagnostics.push(invalid_diagnostic(
            code,
            format!("{field} must be a non-empty string"),
            path,
            artifact_id,
        ));
    }
}

#[doc = " Validate a required array of non-empty strings."]
pub fn validate_string_array_field(
    object: &BTreeMap<String, JsonValue>,
    field: &str,
    path: impl Into<String>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
    code: &str,
) {
    let path = path.into();
    let Some(JsonValue::Array(items)) = object.get(field) else {
        diagnostics.push(invalid_diagnostic(
            code,
            format!("{field} must be an array"),
            path,
            artifact_id,
        ));
        return;
    };
    for (index, item) in items.iter().enumerate() {
        if !matches!(item, JsonValue::String(text) if !text.trim().is_empty()) {
            diagnostics.push(invalid_diagnostic(
                code,
                "element must be a non-empty string",
                format!("{path}[{index}]"),
                artifact_id,
            ));
        }
    }
}

pub(super) fn require_non_empty_string(
    value: &str,
    path: impl Into<String>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
    code: &str,
) {
    if value.trim().is_empty() {
        diagnostics.push(invalid_diagnostic(
            code,
            "value must be a non-empty string",
            path,
            artifact_id,
        ));
    }
}

pub(super) fn validate_optional_non_empty(
    value: Option<&str>,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    if let Some(text) = value
        && text.trim().is_empty()
    {
        diagnostics.push(invalid_diagnostic(
            "ir.validation.invalid_artifact",
            format!("{path} must be a non-empty string"),
            path,
            artifact_id,
        ));
    }
}

#[doc = " Construct a standard error diagnostic."]
#[must_use]
pub fn invalid_diagnostic(
    code: &str,
    message: impl Into<String>,
    path: impl Into<String>,
    artifact_id: Option<&str>,
) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity: DiagnosticSeverity::Error,
        message: message.into(),
        artifact_id: artifact_id.map(str::to_string),
        path: Some(path.into()),
        remediation: Some(DiagnosticRemediation::FixDefinition),
    }
}
