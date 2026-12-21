use std::collections::BTreeSet;

use norn_core::Abs;
use norn_core::persisted::{setting_value, setting_window};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactPayload, Diagnostic, DiagnosticRemediation,
    DiagnosticSeverity, EntityRoot, LabelCatalogRoot, OpaquePayload, PolicyRoot, SettingRoot,
};

use crate::envelope::invalid_diagnostic;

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
    entity: &OpaquePayload,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    let is_v2 = entity
        .0
        .get("entityVersion")
        .and_then(norn_ir::JsonValue::as_str)
        == Some(norn_ir::ENTITY_IR_V2_VERSION);
    if !is_v2 {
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
        }
    }
}

fn check_setting_typed_root(
    payload: &ArtifactPayload,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    let Some(root) = decode_typed!(
        SettingRoot,
        payload,
        "setting.validation.invalid_payload",
        diagnostics,
        artifact_id
    ) else {
        return;
    };
    let Some(extension) = root
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.get(crate::v2_ext::EXTENSION_KEY))
    else {
        return;
    };
    let Some(fields) = extension.as_object() else {
        diagnostics.push(invalid_diagnostic(
            "setting.validation.invalid_payload",
            "expected an object for typed setting metadata",
            "payload.extensions.norn.v2/1.0.0",
            artifact_id,
        ));
        return;
    };
    let Some(raw_type) = fields.get("type") else {
        return;
    };
    if let Err(path) = setting_window(&root) {
        diagnostics.push(invalid_diagnostic(
            "setting.validation.invalid_payload",
            "a typed setting needs valid boundaries covering at least one UTC calendar day",
            path,
            artifact_id,
        ));
        return;
    }
    let ty: CoreType = match raw_type.decode() {
        Ok(ty) => ty,
        Err(error) => {
            diagnostics.push(invalid_diagnostic(
                "setting.validation.invalid_payload",
                error,
                "payload.extensions.norn.v2/1.0.0.type",
                artifact_id,
            ));
            return;
        }
    };
    let bounds = match Abs::of(&ty) {
        Ok(bounds) => bounds,
        Err(error) => {
            diagnostics.push(invalid_diagnostic(
                "setting.validation.invalid_payload",
                error,
                "payload.extensions.norn.v2/1.0.0.type",
                artifact_id,
            ));
            return;
        }
    };
    let Some(value) = setting_value(&ty, &root.value) else {
        diagnostics.push(invalid_diagnostic(
            "setting.validation.invalid_payload",
            "setting value does not match declared v2 type",
            "payload.value",
            artifact_id,
        ));
        return;
    };
    if !bounds.contains(&value) {
        diagnostics.push(invalid_diagnostic(
            "setting.validation.invalid_payload",
            "setting value is outside declared v2 type bounds",
            "payload.value",
            artifact_id,
        ));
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
        ArtifactPayload::BusinessPack(_) => {
            crate::ontology::check_root(payload, artifact_id, diagnostics);
        }
        ArtifactPayload::Setting(_) => {
            check_setting_typed_root(payload, diagnostics, artifact_id);
        }
        ArtifactPayload::Labels(_) => {
            check_decode!(LabelCatalogRoot, "labels.validation.invalid_payload");
        }
        ArtifactPayload::Relation(rel) => {
            if rel.0.contains_key("entityVersion") {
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
        | ArtifactPayload::Connector(_)
        | ArtifactPayload::Widget(_)
        | ArtifactPayload::SourceSchema(_)
        | ArtifactPayload::Mapping(_)
        | ArtifactPayload::DefinedConcept(_)
        | ArtifactPayload::Model(_)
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

fn validate_artifact_kind(
    value: &serde_json::Value,
    artifact_id: Option<&str>,
) -> Result<(), Vec<Diagnostic>> {
    match value.get("kind") {
        Some(serde_json::Value::String(kind)) => {
            if let Some((_, reason)) = RETIRED_KINDS.iter().find(|(retired, _)| retired == kind) {
                return Err(vec![envelope_diagnostic(
                    codes::RETIRED_KIND,
                    *reason,
                    Some("kind"),
                    artifact_id.map(str::to_owned),
                )]);
            }
            if serde_json::from_value::<ArtifactKind>(serde_json::Value::String(kind.clone()))
                .is_err()
            {
                return Err(vec![envelope_diagnostic(
                    codes::UNKNOWN_KIND,
                    format!("artifact kind '{kind}' is not a known kind"),
                    Some("kind"),
                    artifact_id.map(str::to_owned),
                )]);
            }
        }
        Some(_) => {
            return Err(vec![envelope_diagnostic(
                codes::UNKNOWN_KIND,
                "kind must be a string",
                Some("kind"),
                artifact_id.map(str::to_owned),
            )]);
        }
        None => {}
    }
    Ok(())
}

pub fn decode_artifact_json(
    value: &serde_json::Value,
) -> Result<ArtifactEnvelope, Vec<Diagnostic>> {
    let artifact_id = value
        .get("artifactId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    validate_artifact_kind(value, artifact_id.as_deref())?;
    serde_json::from_value::<ArtifactEnvelope>(value.clone()).map_err(|error| {
        vec![envelope_diagnostic(
            codes::INVALID_ENVELOPE,
            format!("artifact envelope does not decode: {error}"),
            None,
            artifact_id,
        )]
    })
}

pub fn decode_artifact_json_owned(
    value: serde_json::Value,
) -> Result<ArtifactEnvelope, Vec<Diagnostic>> {
    let artifact_id = value
        .get("artifactId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    validate_artifact_kind(&value, artifact_id.as_deref())?;
    serde_json::from_value::<ArtifactEnvelope>(value).map_err(|error| {
        vec![envelope_diagnostic(
            codes::INVALID_ENVELOPE,
            format!("artifact envelope does not decode: {error}"),
            None,
            artifact_id,
        )]
    })
}

#[cfg(test)]
mod tests;
