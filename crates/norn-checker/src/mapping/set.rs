//! Artifact-set level mapping admission, coverage collection, and compilation.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::mapping::MappingIr;
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload, PropertyTypeName};

use crate::entity_scopes::ScopedViews;
use crate::lint::coverage::{
    IgnoredSourceField, MappingCoverage, MemberCoverage, MemberRef, MemberStatus, SourceRef,
};
use crate::property_types::error;
use crate::receipt::ArtifactRef;
use crate::source_schema::{check_source_schema, decode_source_schema};
use crate::{Diagnostic, Span};

use super::compile::{CompiledMapping, compile_mapping};
use super::{check_mapping, codes, decode_mapping};

/// The provenance key `<artifactId>@<version>` of a `mapping` artifact.
#[must_use]
pub fn mapping_key(artifact: &ArtifactEnvelope) -> String {
    format!("{}@{}", artifact.artifact_id, artifact.version)
}

/// Check every candidate `source_schema` and `mapping` artifact in `artifacts`.
#[must_use]
pub fn check_mapping_artifacts(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let views = ScopedViews::new(artifacts, base, registry);
    let mut schemas: BTreeMap<(&str, &str), (SourceSchemaIr, String)> = BTreeMap::new();

    for artifact in artifacts.iter().chain(base) {
        if artifact.kind() != ArtifactKind::SourceSchema {
            continue;
        }
        let is_candidate = artifacts
            .iter()
            .any(|c| c.artifact_id == artifact.artifact_id && c.version == artifact.version);
        let value = serde_json::to_value(artifact.payload.to_json_value()).unwrap_or_default();
        match decode_source_schema(&value) {
            Ok(doc) => {
                if let Ok(hash) = ArtifactRef::of(artifact) {
                    schemas.insert(
                        (artifact.artifact_id.as_str(), artifact.version.as_str()),
                        (doc, hash.sha256),
                    );
                }
            }
            Err(findings) if is_candidate => {
                for mut finding in findings {
                    finding.artifact_id = Some(artifact.artifact_id.clone());
                    out.push(finding);
                }
            }
            Err(_) => {}
        }
    }

    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Mapping)
    {
        if artifact.artifact_id.contains('@') {
            out.push(with_artifact(
                error(
                    codes::INVALID_KEY,
                    "mapping artifactId must not contain '@'".into(),
                    Span::pointer("/artifactId"),
                ),
                &artifact.artifact_id,
            ));
        }
        let value = serde_json::to_value(artifact.payload.to_json_value()).unwrap_or_default();
        let mapping = match decode_mapping(&value) {
            Ok(m) => m,
            Err(findings) => {
                out.extend(
                    findings
                        .into_iter()
                        .map(|f| with_artifact(f, &artifact.artifact_id)),
                );
                continue;
            }
        };
        let key = (
            mapping.source.schema_id.as_str(),
            mapping.source.version.as_str(),
        );
        let Some((schema, actual_hash)) = schemas.get(&key) else {
            out.push(with_artifact(
                error(
                    codes::UNRESOLVED_SOURCE,
                    format!(
                        "source_schema {}@{} not found or invalid",
                        mapping.source.schema_id, mapping.source.version
                    ),
                    Span::pointer("/payload/source"),
                ),
                &artifact.artifact_id,
            ));
            continue;
        };
        if actual_hash != &mapping.source.sha256 {
            out.push(with_artifact(
                error(
                    codes::SOURCE_HASH_MISMATCH,
                    "bound source_schema sha256 does not match".into(),
                    Span::pointer("/payload/source/sha256"),
                ),
                &artifact.artifact_id,
            ));
        }
        match views.known(artifact).mapping_model() {
            Ok(model) => {
                for finding in check_mapping(&mapping, schema, model) {
                    out.push(with_artifact(finding, &artifact.artifact_id));
                }
            }
            Err(findings) => {
                out.extend(
                    findings
                        .iter()
                        .cloned()
                        .map(|f| with_artifact(f, &artifact.artifact_id)),
                );
            }
        }
    }
    out
}

/// Compile one admitted `mapping` artifact against its visible `source_schema` and model.
pub fn compile_mapping_artifact(
    artifact: &ArtifactEnvelope,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Result<CompiledMapping, Vec<Diagnostic>> {
    let value = serde_json::to_value(artifact.payload.to_json_value()).unwrap_or_default();
    let mapping = decode_mapping(&value)?;
    let source = artifacts
        .iter()
        .chain(base)
        .find(|a| {
            a.kind() == ArtifactKind::SourceSchema
                && a.artifact_id == mapping.source.schema_id
                && a.version == mapping.source.version
        })
        .ok_or_else(|| {
            vec![error(
                codes::UNRESOLVED_SOURCE,
                format!(
                    "source_schema {}@{} not found",
                    mapping.source.schema_id, mapping.source.version
                ),
                Span::pointer("/payload/source"),
            )]
        })?;
    let source_val = serde_json::to_value(source.payload.to_json_value()).unwrap_or_default();
    let schema = decode_source_schema(&source_val)?;
    let schema_findings = check_source_schema(&schema);
    if !schema_findings.is_empty() {
        return Err(schema_findings);
    }
    let registry = BTreeSet::new();
    let views = ScopedViews::new(artifacts, base, &registry);
    let model = views.known(artifact).mapping_model().clone()?;
    let findings = check_mapping(&mapping, &schema, &model);
    if !findings.is_empty() {
        return Err(findings);
    }
    Ok(compile_mapping(
        &mapping_key(artifact),
        &mapping,
        &schema,
        &model,
    ))
}

/// Collect static coverage summaries for mapping artifacts in `artifacts`.
#[must_use]
pub fn collect_mapping_coverage(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<MappingCoverage> {
    let registry = BTreeSet::new();
    let views = ScopedViews::new(artifacts, base, &registry);
    let mut out = Vec::new();
    for artifact in artifacts
        .iter()
        .filter(|a| matches!(a.payload, ArtifactPayload::Mapping(_)))
    {
        let value = serde_json::to_value(artifact.payload.to_json_value()).unwrap_or_default();
        let Ok(mapping): Result<MappingIr, _> = serde_json::from_value(value) else {
            continue;
        };
        let Ok(model) = views.known(artifact).mapping_model() else {
            continue;
        };
        for map in &mapping.maps {
            let Some(target) = model.object_type_of(&map.target.entity) else {
                continue;
            };
            let mut members = Vec::new();
            for prop in &map.properties {
                members.push(MemberCoverage {
                    member: MemberRef::Property(prop.property.clone()),
                    status: MemberStatus::Mapped {
                        source_fields: Vec::new(),
                    },
                });
            }
            for link in &map.links {
                members.push(MemberCoverage {
                    member: MemberRef::Link(link.link.clone()),
                    status: MemberStatus::Mapped {
                        source_fields: Vec::new(),
                    },
                });
            }
            for gap in &map.gaps {
                members.push(MemberCoverage {
                    member: MemberRef::Property(norn_ir::PropertyId(gap.member.clone())),
                    status: MemberStatus::Gap {
                        reason: format!("{:?}", gap.reason),
                    },
                });
            }
            out.push(MappingCoverage {
                mapping_artifact_id: artifact.artifact_id.clone(),
                mapping_version: artifact.version.clone(),
                source: SourceRef {
                    schema_id: mapping.source.schema_id.clone(),
                    entity: map.source.dataset.clone(),
                    fields: Vec::new(),
                },
                target: target.clone(),
                members,
                ignored_source_fields: map
                    .ignored_fields
                    .iter()
                    .map(|f| IgnoredSourceField {
                        field: f.field.clone(),
                        reason: f.reason.clone(),
                    })
                    .collect(),
            });
        }
    }
    out
}

fn with_artifact(mut diagnostic: Diagnostic, artifact_id: &str) -> Diagnostic {
    diagnostic.artifact_id = Some(artifact_id.to_owned());
    diagnostic
}
