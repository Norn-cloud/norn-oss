//! Single-pass serde decode and typed-root validation for active v2/v3 payloads.

use std::collections::BTreeSet;

use norn_ir::mapping::MappingDocument;
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactPayload, BusinessPackRoot, ConnectorRoot,
    DefinedConceptRoot, Diagnostic, DiagnosticRemediation, DiagnosticSeverity, EntityRoot,
    LabelCatalogRoot, PolicyRoot, SettingRoot, WidgetRoot,
};

use crate::envelope::invalid_diagnostic;

/// Stable diagnostic codes emitted by typed-root decode and validation.
pub mod codes {
    pub const RETIRED_KIND: &str = "ir.validation.retired_kind";
    pub const UNKNOWN_KIND: &str = "ir.validation.unknown_kind";
    pub const INVALID_ENVELOPE: &str = "ir.validation.invalid_envelope";
    pub const KIND_MISMATCH: &str = "ir.validation.kind_mismatch";
    pub const RELATION_V2_IS_LINK: &str = "relation.validation.v2_relation_is_link";
}

const RETIRED_KINDS: &[(&str, &str)] = &[(
    "process",
    "artifact kind 'process' is retired: model Run and Task as EntityIR types and decision graphs as RuleIR",
)];

macro_rules! decode_typed {
    ($ty:ty, $payload:expr, $code:expr, $diagnostics:expr, $artifact_id:expr) => {{
        match serde_json::to_value($payload.to_json_value()) {
            Ok(value) => match serde_path_to_error::deserialize::<_, $ty>(value) {
                Ok(root) => Some(root),
                Err(error) => {
                    let p = error.path().to_string();
                    let path = if p.is_empty() || p == "." {
                        "payload".to_owned()
                    } else {
                        format!("payload.{p}")
                    };
                    $diagnostics.push(invalid_diagnostic(
                        $code,
                        error.into_inner().to_string(),
                        path,
                        $artifact_id,
                    ));
                    None
                }
            },
            Err(_) => {
                $diagnostics.push(invalid_diagnostic(
                    $code,
                    "payload cannot be represented as JSON",
                    "payload",
                    $artifact_id,
                ));
                None
            }
        }
    }};
}

fn push_local(
    findings: Vec<crate::Diagnostic>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    for finding in findings {
        let path = finding
            .span
            .map(|span| span.pointer.trim_start_matches('/').replace('/', "."));
        diagnostics.push(Diagnostic {
            code: finding.code.as_str().to_owned(),
            severity: finding.severity,
            message: finding.message,
            artifact_id: finding
                .artifact_id
                .or_else(|| artifact_id.map(str::to_owned)),
            path,
            remediation: finding.remediation.into_option(),
        });
    }
}

fn check_marking_catalog(
    markings: &[norn_ir::MarkingIr],
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    let mut seen = BTreeSet::new();
    for (idx, marking) in markings.iter().enumerate() {
        let id = marking.id.as_str();
        if id.is_empty() || !seen.insert(id) {
            diagnostics.push(invalid_diagnostic(
                "entity.validation.invalid_payload",
                format!("invalid or duplicate marking id '{id}'"),
                format!("payload.markings[{idx}].id"),
                artifact_id,
            ));
        }
        if marking.category.trim().is_empty() {
            diagnostics.push(invalid_diagnostic(
                "entity.validation.invalid_payload",
                "marking category must not be empty",
                format!("payload.markings[{idx}].category"),
                artifact_id,
            ));
        }
    }
}

fn check_entity_typed_root(
    payload: &ArtifactPayload,
    entity: &norn_ir::EntityPayload,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    if !entity.is_entity_ir_v2() {
        diagnostics.push(invalid_diagnostic(
            "entity.validation.invalid_payload",
            "EntityIR v1 payload is retired; author entityVersion \"2.0\"",
            "payload",
            artifact_id,
        ));
        return;
    }
    if let Some(root) = decode_typed!(
        EntityRoot,
        payload,
        "entity.validation.invalid_payload",
        diagnostics,
        artifact_id
    ) {
        match root {
            EntityRoot::V2(obj) => push_local(
                crate::entity_model::check_object_type_local(&obj.object_type),
                diagnostics,
                artifact_id,
            ),
            EntityRoot::V2Interface(iface) => push_local(
                crate::entity_model::check_interface_local(&iface.interface),
                diagnostics,
                artifact_id,
            ),
            EntityRoot::V2Extension(ext) => push_local(
                crate::entity_model::check_object_type_extension_local(&ext.object_type_extension),
                diagnostics,
                artifact_id,
            ),
            EntityRoot::V2PropertyTypes(cat) => push_local(
                crate::entity_artifacts::check_property_type_catalog_local(&cat.property_types),
                diagnostics,
                artifact_id,
            ),
            EntityRoot::V2Markings(cat) => {
                check_marking_catalog(&cat.markings, diagnostics, artifact_id);
            }
            EntityRoot::V1(_) => diagnostics.push(invalid_diagnostic(
                "entity.validation.invalid_payload",
                "EntityIR v1 payload is retired",
                "payload",
                artifact_id,
            )),
        }
    }
}

pub(crate) fn check_typed_root(
    payload: &ArtifactPayload,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    macro_rules! check_decode {
        ($ty:ty, $code:literal) => {{
            let _ = decode_typed!($ty, payload, $code, diagnostics, artifact_id);
        }};
    }
    match payload {
        ArtifactPayload::Entity(entity) => {
            check_entity_typed_root(payload, entity, diagnostics, artifact_id);
        }
        ArtifactPayload::Policy(_) => {
            check_decode!(PolicyRoot, "policy.validation.invalid_payload");
        }
        ArtifactPayload::Connector(_) => {
            check_decode!(ConnectorRoot, "connector.validation.invalid_payload");
        }
        ArtifactPayload::Setting(_) => {
            check_decode!(SettingRoot, "setting.validation.invalid_payload");
        }
        ArtifactPayload::BusinessPack(_) => {
            check_decode!(BusinessPackRoot, "business_pack.validation.invalid_payload");
        }
        ArtifactPayload::Widget(_) => {
            check_decode!(WidgetRoot, "widget.validation.invalid_payload");
        }
        ArtifactPayload::SourceSchema(_) => {
            check_decode!(SourceSchemaIr, "source_schema.validation.invalid_document");
        }
        ArtifactPayload::Mapping(_) => {
            check_decode!(MappingDocument, "mapping.validation.invalid_document");
        }
        ArtifactPayload::DefinedConcept(_) => {
            check_decode!(
                DefinedConceptRoot,
                "defined_concept.validation.invalid_payload"
            );
        }
        ArtifactPayload::Labels(_) => {
            check_decode!(LabelCatalogRoot, "labels.validation.invalid_payload");
        }
        ArtifactPayload::Model(_) => {
            crate::model::check_local(payload, diagnostics, artifact_id);
        }
        ArtifactPayload::Relation(rel) => {
            if rel.unknown_fields().contains("entityVersion") {
                diagnostics.push(invalid_diagnostic(
                    codes::RELATION_V2_IS_LINK,
                    "RelationIR has no v2 form: declare a link in payload.objectType.links",
                    "payload.entityVersion",
                    artifact_id,
                ));
            }
        }
        ArtifactPayload::Action(_)
        | ArtifactPayload::Rule(_)
        | ArtifactPayload::Law(_)
        | ArtifactPayload::Customization(_)
        | ArtifactPayload::Derived(_) => {}
    }
}

fn envelope_diagnostic(
    code: &str,
    message: impl Into<String>,
    path: Option<&str>,
    artifact_id: Option<String>,
) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity: DiagnosticSeverity::Error,
        message: message.into(),
        artifact_id,
        path: path.map(str::to_string),
        remediation: Some(DiagnosticRemediation::FixDefinition),
    }
}

/// Decode an artifact envelope from its JSON value.
///
/// # Errors
/// Returns diagnostics when the value is not a decodable envelope.
pub fn decode_artifact_json(
    value: &serde_json::Value,
) -> Result<ArtifactEnvelope, Vec<Diagnostic>> {
    let artifact_id = value
        .get("artifactId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    match value.get("kind") {
        Some(serde_json::Value::String(kind)) => {
            if let Some((_, reason)) = RETIRED_KINDS.iter().find(|(retired, _)| retired == kind) {
                return Err(vec![envelope_diagnostic(
                    codes::RETIRED_KIND,
                    *reason,
                    Some("kind"),
                    artifact_id,
                )]);
            }
            if serde_json::from_value::<ArtifactKind>(serde_json::Value::String(kind.clone()))
                .is_err()
            {
                return Err(vec![envelope_diagnostic(
                    codes::UNKNOWN_KIND,
                    format!("artifact kind '{kind}' is not a known kind"),
                    Some("kind"),
                    artifact_id,
                )]);
            }
        }
        Some(_) => {
            return Err(vec![envelope_diagnostic(
                codes::UNKNOWN_KIND,
                "kind must be a string",
                Some("kind"),
                artifact_id,
            )]);
        }
        None => {}
    }
    serde_json::from_value::<ArtifactEnvelope>(value.clone()).map_err(|error| {
        vec![envelope_diagnostic(
            codes::INVALID_ENVELOPE,
            format!("artifact envelope does not decode: {error}"),
            None,
            artifact_id,
        )]
    })
}
