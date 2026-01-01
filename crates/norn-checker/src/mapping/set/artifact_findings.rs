//! Envelope-level mapping findings: key grammar, payload location and
//! declared artifact dependencies.

use norn_ir::mapping::MappingIr;
use norn_ir::{ArtifactEnvelope, ArtifactKind};

use super::{SEMVER, mapping_key};
use crate::mapping::codes;
use crate::property_types::error;
use crate::{Diagnostic, Span};

pub(super) fn key_findings(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if artifact.artifact_id.contains('@') {
        out.push(error(
            codes::INVALID_KEY,
            format!(
                "mapping id {:?} contains '@', so its key {:?} is ambiguous",
                artifact.artifact_id,
                mapping_key(artifact)
            ),
            Span::pointer("/artifactId"),
        ));
    }
    let semver = SEMVER
        .as_ref()
        .is_some_and(|grammar| grammar.is_match(&artifact.version));
    if !semver {
        out.push(error(
            codes::INVALID_KEY,
            format!(
                "mapping version {:?} is not a SemVer version",
                artifact.version
            ),
            Span::pointer("/version"),
        ));
    }
    out.into_iter()
        .map(|mut finding| {
            finding.artifact_id = Some(artifact.artifact_id.clone());
            finding
        })
        .collect()
}

/// Locate a document finding in its artifact: set the artifact id and move
/// the pointer under `/payload`.
pub(super) fn in_payload(mut finding: Diagnostic, artifact: &ArtifactEnvelope) -> Diagnostic {
    if let Some(span) = finding.span.as_mut() {
        span.pointer = format!("/payload{}", span.pointer);
    }
    finding.artifact_id = Some(artifact.artifact_id.clone());
    finding
}

/// Keep semantic references on the artifact-set dependency graph. The set
/// resolver checks exact versions, kinds, scopes, and availability.
pub(super) fn dependency_findings(
    artifact: &ArtifactEnvelope,
    mapping: &MappingIr,
) -> Vec<Diagnostic> {
    let declares = |id: &str, kind: ArtifactKind, version: Option<&str>| {
        artifact.dependencies.iter().any(|dependency| {
            dependency.artifact_id == id
                && dependency.kind == kind
                && dependency.required
                && dependency
                    .version
                    .as_deref()
                    .is_some_and(|pinned| version.is_none_or(|expected| pinned == expected))
        })
    };
    let mut out = Vec::new();
    let mut require = |id: &str, kind: ArtifactKind, version: Option<&str>, at: Span| {
        if !declares(id, kind, version) {
            out.push(in_payload(
                error(
                    codes::UNDECLARED_DEPENDENCY,
                    format!(
                        "artifact reference {id:?} is not a required, exact-version dependency"
                    ),
                    at,
                ),
                artifact,
            ));
        }
    };
    require(
        &mapping.source.schema_id,
        ArtifactKind::SourceSchema,
        Some(&mapping.source.version),
        Span::pointer("/source"),
    );
    for binding in &mapping.path_mappings {
        for id in binding
            .source_entities
            .iter()
            .chain(&binding.target_entities)
        {
            require(
                id,
                ArtifactKind::Entity,
                None,
                Span::pointer("/pathMappings"),
            );
        }
    }
    for (index, interface) in mapping.interfaces.iter().enumerate() {
        require(
            interface,
            ArtifactKind::Entity,
            None,
            Span::from_segments(["interfaces", index.to_string().as_str()]),
        );
    }
    for (index, map) in mapping.maps.iter().enumerate() {
        for (member, id) in [
            ("entity", &map.target.entity),
            ("interface", &map.target.interface),
        ] {
            require(
                id,
                ArtifactKind::Entity,
                None,
                Span::from_segments(["maps", index.to_string().as_str(), "target", member]),
            );
        }
    }
    out
}
