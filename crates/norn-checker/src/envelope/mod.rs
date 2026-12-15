//! Artifact-envelope checks using compact single-pass typed-root validation.

/// Shared JSON-shape, field, and diagnostic helpers for envelope validators.
pub mod helpers;

use norn_ir::identifier_limits::MAX_ACTION_ID_BYTES;
use norn_ir::{
    ArtifactDependency, ArtifactEnvelope, ArtifactKind, ArtifactPayload, ArtifactProvenance,
    Diagnostic, DiagnosticRemediation, DiagnosticSeverity, JsonValue, SUPPORTED_IR_VERSION,
    ScopeRef,
};

pub(crate) use helpers::invalid_diagnostic;

use crate::expression_diagnostics::ExpressionLocations;
use helpers::{identifier_too_long, require_non_empty_string, validate_optional_non_empty};

/// Stable diagnostic for identifier lengths at admission boundaries.
pub const IDENTIFIER_TOO_LONG: &str = "identifier.validation.too_long";

/// Stable Ring-0 fail-closed diagnostic emitted when a `Widget` artifact is
/// checked by Ring-0 `norn-checker` alone without Ring-1 `norn-ui-checker`.
pub const WIDGET_RING1_REQUIRED: &str = "widget.validation.ring1_required";

/// Method-call sugar for [`validate_artifact`].
pub trait ArtifactValidation {
    /// Validate the envelope and its kind payload.
    ///
    /// # Errors
    /// Returns every diagnostic found when the envelope is invalid.
    fn validate(&self) -> Result<(), Vec<Diagnostic>>;
}

impl ArtifactValidation for ArtifactEnvelope {
    fn validate(&self) -> Result<(), Vec<Diagnostic>> {
        validate_artifact(self)
    }
}

/// Validate one artifact envelope and its kind payload.
///
/// # Errors
/// Returns every diagnostic found when the envelope is invalid.
pub fn validate_artifact(artifact: &ArtifactEnvelope) -> Result<(), Vec<Diagnostic>> {
    let (diagnostics, _) = collect_artifact_diagnostics(artifact);
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    {
        Err(diagnostics)
    } else {
        Ok(())
    }
}

/// Collect legacy Ring-0 envelope and typed-root diagnostics for one artifact.
#[must_use]
pub(crate) fn collect_artifact_diagnostics(
    artifact: &ArtifactEnvelope,
) -> (Vec<Diagnostic>, ExpressionLocations) {
    let mut diagnostics = Vec::new();
    let artifact_id = Some(artifact.artifact_id.as_str());

    if artifact.ir_version != SUPPORTED_IR_VERSION {
        diagnostics.push(Diagnostic {
            code: "ir.validation.unsupported_version".to_string(),
            severity: DiagnosticSeverity::Error,
            message: format!("unsupported IR version '{}'", artifact.ir_version),
            artifact_id: Some(artifact.artifact_id.clone()),
            path: Some("irVersion".to_string()),
            remediation: Some(DiagnosticRemediation::UpgradeIr),
        });
    }
    for (val, field) in [
        (&artifact.artifact_id, "artifactId"),
        (&artifact.namespace, "namespace"),
        (&artifact.name, "name"),
        (&artifact.version, "version"),
    ] {
        if val.trim().is_empty() {
            diagnostics.push(required_field(field));
        }
    }
    if artifact.kind() == ArtifactKind::Action && artifact.name.len() > MAX_ACTION_ID_BYTES {
        diagnostics.push(identifier_too_long(
            "action name",
            artifact.name.len(),
            MAX_ACTION_ID_BYTES,
            "name",
            artifact_id,
        ));
    }

    validate_scope_ref(&artifact.scope, &mut diagnostics, artifact_id);
    validate_dependencies(
        &artifact.dependencies,
        &mut diagnostics,
        &artifact.artifact_id,
        &artifact.version,
    );
    validate_provenance(&artifact.provenance, &mut diagnostics, artifact_id);

    let payload = artifact.payload.to_json_value();
    validate_json_value(&payload, "payload", &mut diagnostics, artifact_id);
    validate_kind_payload(artifact, &mut diagnostics);

    (diagnostics, ExpressionLocations::new())
}

fn required_field(path: &str) -> Diagnostic {
    Diagnostic {
        code: "ir.validation.required_field".to_string(),
        severity: DiagnosticSeverity::Error,
        message: format!("{path} is required"),
        artifact_id: None,
        path: Some(path.to_string()),
        remediation: Some(DiagnosticRemediation::FixDefinition),
    }
}

fn validate_kind_payload(artifact: &ArtifactEnvelope, diagnostics: &mut Vec<Diagnostic>) {
    let artifact_id = Some(artifact.artifact_id.as_str());
    let before = diagnostics.len();
    let code = artifact_payload_validation_code(&artifact.kind());
    for field in artifact.payload.unknown_fields() {
        diagnostics.push(invalid_diagnostic(
            code,
            format!("unknown field '{field}' is not allowed"),
            format!("payload.{field}"),
            artifact_id,
        ));
    }
    if artifact.payload.has_invalid_extensions() {
        diagnostics.push(invalid_diagnostic(
            code,
            "extensions must be an object map",
            "payload.extensions",
            artifact_id,
        ));
    }
    if matches!(artifact.payload, ArtifactPayload::Law(_)) {
        diagnostics.extend(
            crate::verification::check_law_local(artifact)
                .into_iter()
                .map(|d| norn_ir::Diagnostic {
                    code: d.code.as_str().to_owned(),
                    severity: d.severity,
                    message: d.message,
                    artifact_id: d.artifact_id,
                    path: d
                        .span
                        .map(|span| span.pointer.trim_start_matches('/').replace('/', ".")),
                    remediation: d.remediation.into_option(),
                }),
        );
    }
    if diagnostics
        .iter()
        .skip(before)
        .all(|d| d.severity != DiagnosticSeverity::Error)
        || matches!(artifact.payload, ArtifactPayload::Widget(_))
    {
        crate::typed_roots::check_typed_root(&artifact.payload, diagnostics, artifact_id);
    }
    if matches!(artifact.payload, ArtifactPayload::Widget(_)) {
        diagnostics.push(invalid_diagnostic(
            WIDGET_RING1_REQUIRED,
            "widget artifacts require Ring-1 norn-ui-checker validation and cannot be admitted by Ring-0 norn-checker alone",
            "payload",
            artifact_id,
        ));
    }
}

/// The payload object the kind validators walk without `extensions` or unknown fields.
#[must_use]
pub fn validation_json_value(payload: &ArtifactPayload) -> JsonValue {
    let mut value = payload.to_json_value();
    if let JsonValue::Object(object) = &mut value {
        object.remove("extensions");
        for field in payload.unknown_fields() {
            object.remove(field);
        }
    }
    value
}

const fn artifact_payload_validation_code(kind: &ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Entity => "entity.validation.invalid_payload",
        ArtifactKind::Relation => "relation.validation.invalid_payload",
        ArtifactKind::Action => "action.validation.invalid_payload",
        ArtifactKind::Rule => "rule.validation.invalid_payload",
        ArtifactKind::Connector => "connector.validation.invalid_payload",
        ArtifactKind::Widget => "widget.validation.invalid_payload",
        ArtifactKind::Customization => "customization.validation.invalid_payload",
        ArtifactKind::Setting => "setting.validation.invalid_payload",
        ArtifactKind::BusinessPack => "business_pack.validation.invalid_payload",
        ArtifactKind::Policy => "policy.validation.invalid_payload",
        ArtifactKind::Derived => "derived.validation.invalid_payload",
        ArtifactKind::SourceSchema => "source_schema.validation.invalid_document",
        ArtifactKind::Mapping => "mapping.validation.invalid_document",
        ArtifactKind::Law => crate::verification::codes::INVALID_DOCUMENT,
        ArtifactKind::DefinedConcept => "defined_concept.validation.invalid_payload",
        ArtifactKind::Labels => "labels.validation.invalid_payload",
        ArtifactKind::Model => "model.validation.invalid_payload",
    }
}

fn validate_scope_ref(
    scope: &ScopeRef,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    for (val, path) in [
        (scope.org_id.as_deref(), "scope.orgId"),
        (scope.tenant_id.as_deref(), "scope.tenantId"),
        (scope.workspace_id.as_deref(), "scope.workspaceId"),
        (scope.environment_id.as_deref(), "scope.environmentId"),
        (scope.business_unit_id.as_deref(), "scope.businessUnitId"),
    ] {
        validate_optional_non_empty(val, path, diagnostics, artifact_id);
    }
}

fn validate_dependencies(
    dependencies: &[ArtifactDependency],
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: &str,
    artifact_version: &str,
) {
    for (index, dependency) in dependencies.iter().enumerate() {
        require_non_empty_string(
            &dependency.artifact_id,
            format!("dependencies[{index}].artifactId"),
            diagnostics,
            Some(artifact_id),
            "ir.validation.invalid_artifact",
        );
        let version_path = format!("dependencies[{index}].version");
        let Some(version) = dependency.version.as_deref() else {
            diagnostics.push(dependency_diagnostic(
                "dependency version must be explicit",
                version_path,
                artifact_id,
            ));
            continue;
        };
        if version.trim().is_empty() {
            diagnostics.push(dependency_diagnostic(
                "dependency version must be a non-empty string",
                version_path,
                artifact_id,
            ));
            continue;
        }
        if dependency.artifact_id == artifact_id && version == artifact_version {
            diagnostics.push(dependency_diagnostic(
                "artifact cannot depend on itself",
                format!("dependencies[{index}]"),
                artifact_id,
            ));
        }
    }
}

fn dependency_diagnostic(
    message: impl Into<String>,
    path: impl Into<String>,
    artifact_id: &str,
) -> Diagnostic {
    Diagnostic {
        code: "ir.validation.invalid_dependency".to_string(),
        severity: DiagnosticSeverity::Error,
        message: message.into(),
        artifact_id: Some(artifact_id.to_string()),
        path: Some(path.into()),
        remediation: Some(DiagnosticRemediation::ResolveDependency),
    }
}

fn validate_provenance(
    provenance: &ArtifactProvenance,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    for (val, path) in [
        (provenance.source_path.as_deref(), "provenance.sourcePath"),
        (provenance.actor_id.as_deref(), "provenance.actorId"),
        (provenance.created_at.as_deref(), "provenance.createdAt"),
    ] {
        validate_optional_non_empty(val, path, diagnostics, artifact_id);
    }
}

fn validate_json_value(
    value: &JsonValue,
    path: impl Into<String>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    let path = path.into();
    match value {
        JsonValue::Number(n) if !n.is_finite() => diagnostics.push(invalid_diagnostic(
            "ir.validation.invalid_artifact",
            "number must be finite",
            path,
            artifact_id,
        )),
        JsonValue::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                validate_json_value(item, format!("{path}[{index}]"), diagnostics, artifact_id);
            }
        }
        JsonValue::Object(object) => {
            for (key, item) in object {
                validate_json_value(item, format!("{path}.{key}"), diagnostics, artifact_id);
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
    }
}
