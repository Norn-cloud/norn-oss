//! Admission of `norn.webhook/1`: declarations that bind a webhook resource
//! to exactly one dataset of an exact mapping. Only the declaration is
//! checked here; verifying each delivery's signature is a runtime receiver's
//! job (see `norn_ir::connector::ConnectorWebhookProfile`).
//!
//! The connector artifact itself must declare each binding over one of its
//! own `webhook` resources, with an HMAC signature check whose header and
//! secret reference are named ([`validate_profile`]). Across the artifact set
//! the pinned mapping, its source schema and the dataset must resolve, the
//! mapping must read that dataset, and the schema must describe the
//! connector's own source system ([`check_set`]). Every other case fails
//! closed.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::connector::{CONNECTOR_WEBHOOK_EXTENSION_KEY, ConnectorWebhookProfile};
use norn_ir::mapping::MappingIr;
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::{ArtifactEnvelope, ArtifactKind, Diagnostic, JsonValue};

use crate::envelope::invalid_diagnostic;
use crate::lifecycle_writes::finding;

const CODE: &str = "connector.validation.invalid_payload";
const SET_CODE: &str = "artifact_set.webhook.invalid_binding";
const MAX_BINDINGS: usize = 64;

/// Whether `name` is an RFC 9110 header field-name token.
pub(crate) fn is_header_token(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn profile(
    payload: &BTreeMap<String, JsonValue>,
) -> Option<Result<ConnectorWebhookProfile, serde_json::Error>> {
    let JsonValue::Object(extensions) = payload.get("extensions")? else {
        return None;
    };
    let value = extensions.get(CONNECTOR_WEBHOOK_EXTENSION_KEY)?;
    Some(serde_json::to_value(value).and_then(serde_json::from_value))
}

/// Check the bindings a connector declares against its own resources.
pub(crate) fn validate_profile(
    payload: &BTreeMap<String, JsonValue>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    let path = format!("payload.extensions.{CONNECTOR_WEBHOOK_EXTENSION_KEY}");
    let Some(decoded) = profile(payload) else {
        return;
    };
    let Ok(profile) = decoded else {
        diagnostics.push(invalid_diagnostic(
            CODE,
            "norn.webhook/1 must be typed bindings: resourceId, mapping, dataset, idPath and signature",
            path,
            artifact_id,
        ));
        return;
    };
    if profile.bindings.is_empty() || profile.bindings.len() > MAX_BINDINGS {
        diagnostics.push(invalid_diagnostic(
            CODE,
            format!("norn.webhook/1 declares between 1 and {MAX_BINDINGS} bindings"),
            format!("{path}.bindings"),
            artifact_id,
        ));
        return;
    }
    let webhooks: BTreeSet<&str> = match payload.get("resources") {
        Some(JsonValue::Array(resources)) => resources
            .iter()
            .filter_map(JsonValue::as_object)
            .filter(|resource| {
                resource.get("kind").and_then(JsonValue::as_string) == Some("webhook")
            })
            .filter_map(|resource| resource.get("resourceId").and_then(JsonValue::as_string))
            .collect(),
        _ => BTreeSet::new(),
    };
    let mut bound = BTreeSet::new();
    for (index, binding) in profile.bindings.iter().enumerate() {
        let at = format!("{path}.bindings[{index}]");
        let blank = |text: &str| text.trim().is_empty() || text.chars().any(char::is_control);
        let signature = &binding.signature;
        let problem = if !declared(&webhooks, &binding.resource_id) {
            Some("resourceId must name a webhook resource of this connector")
        } else if !bound.insert(binding.resource_id.as_str()) {
            Some("a webhook resource has one binding")
        } else if blank(&binding.mapping.artifact_id)
            || blank(&binding.mapping.version)
            || blank(&binding.dataset)
        {
            Some("a binding names an exact mapping artifact, version and dataset")
        } else if !binding.id_path.starts_with('/')
            || crate::connector_path::ConnectorValuePath::parse(&binding.id_path).is_err()
        {
            Some("idPath must be a JSON Pointer to the record identity")
        } else if !is_header_token(&signature.header)
            || blank(&signature.secret_ref)
            || signature.secret_ref.chars().any(char::is_whitespace)
            || signature.prefix.as_deref().is_some_and(str::is_empty)
        {
            Some("the signature names a header token, a secret reference and an optional prefix")
        } else {
            None
        };
        if let Some(problem) = problem {
            diagnostics.push(invalid_diagnostic(CODE, problem, at, artifact_id));
        }
    }
}

/// Whether the connector declares the webhook resource `id`.
fn declared(webhooks: &BTreeSet<&str>, id: &str) -> bool {
    webhooks.contains(id)
}

/// Resolve every candidate connector's bindings against the mappings and
/// source schemas visible to it.
pub(crate) fn check_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<crate::Diagnostic> {
    let pool: Vec<&ArtifactEnvelope> = artifacts.iter().chain(base).collect();
    let mut findings = Vec::new();
    for connector in artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Connector)
    {
        let JsonValue::Object(payload) = connector.payload.to_json_value() else {
            continue;
        };
        let Some(Ok(profile)) = profile(&payload) else {
            continue;
        };
        for (index, binding) in profile.bindings.iter().enumerate() {
            if let Err(message) = resolve(connector, binding, &pool) {
                let pointer = format!(
                    "/payload/extensions/{}/bindings/{index}",
                    CONNECTOR_WEBHOOK_EXTENSION_KEY.replace('/', "~1")
                );
                findings.push(finding(SET_CODE, message, connector, &pointer));
            }
        }
    }
    findings
}

fn resolve(
    connector: &ArtifactEnvelope,
    binding: &norn_ir::connector::ConnectorWebhookBinding,
    pool: &[&ArtifactEnvelope],
) -> Result<(), String> {
    let reference = &binding.mapping;
    let mapping_artifact = pool
        .iter()
        .find(|artifact| {
            artifact.kind() == ArtifactKind::Mapping
                && artifact.artifact_id == reference.artifact_id
                && artifact.version == reference.version
        })
        .ok_or_else(|| {
            format!(
                "webhook binding cannot resolve mapping {}@{}",
                reference.artifact_id, reference.version
            )
        })?;
    if crate::artifact_set::scope_conflict(&connector.scope, &mapping_artifact.scope).is_some() {
        return Err(format!(
            "webhook binding cannot cross the scope of {}",
            reference.artifact_id
        ));
    }
    let mapping = decode(mapping_artifact)
        .and_then(|value| serde_json::from_value::<MappingIr>(value).ok())
        .ok_or("the bound mapping does not decode")?;
    let schema_artifact = pool
        .iter()
        .find(|artifact| {
            artifact.kind() == ArtifactKind::SourceSchema
                && artifact.artifact_id == mapping.source.schema_id
                && artifact.version == mapping.source.version
        })
        .ok_or("the bound mapping's source schema is unresolved")?;
    let schema = decode(schema_artifact)
        .and_then(|value| serde_json::from_value::<SourceSchemaIr>(value).ok())
        .ok_or("the bound source schema does not decode")?;
    if schema.source.system != connector.namespace {
        return Err(format!(
            "the bound source schema describes {}, not this connector's {}",
            schema.source.system, connector.namespace
        ));
    }
    if !schema
        .datasets
        .iter()
        .any(|dataset| dataset.id == binding.dataset)
    {
        return Err(format!(
            "dataset {} is not in the source schema",
            binding.dataset
        ));
    }
    if !mapping
        .maps
        .iter()
        .any(|map| map.source.dataset == binding.dataset)
    {
        return Err(format!(
            "the bound mapping reads no records of {}",
            binding.dataset
        ));
    }
    Ok(())
}

fn decode(artifact: &ArtifactEnvelope) -> Option<serde_json::Value> {
    serde_json::to_value(artifact.payload.to_json_value()).ok()
}
