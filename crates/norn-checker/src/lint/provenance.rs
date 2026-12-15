//! Provenance presence lint rules (`NORN-SRC-001`, `NORN-SRC-002`).

use norn_ir::{ArtifactProvenance, ProvenanceSource};

use super::finding;
use super::model::LintSet;
use crate::Diagnostic;

/// Diagnostic codes of the provenance rules.
pub mod codes {
    pub const UNTRACEABLE_PROVENANCE: &str = "ontology.lint.untraceable_provenance";
    pub const INCOMPLETE_PROVENANCE: &str = "ontology.lint.incomplete_provenance";
}

#[must_use]
pub(crate) fn lint_provenance(set: &LintSet<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for artifact in set.candidates {
        let prov = &artifact.provenance;
        let source = source_name(&prov.source);
        let untraceable = match prov.source {
            ProvenanceSource::Import | ProvenanceSource::Migration => {
                missing(prov.source_path.as_deref()).then_some("sourcePath")
            }
            ProvenanceSource::Agent => missing(prov.actor_id.as_deref()).then_some("actorId"),
            ProvenanceSource::AuthoringSdk | ProvenanceSource::System => None,
        };
        if let Some(member) = untraceable {
            out.push(finding(
                codes::UNTRACEABLE_PROVENANCE,
                format!("this {source} artifact names no provenance {member}, so its origin cannot be traced"),
                &artifact.artifact_id,
                Some("/provenance".to_owned()),
            ));
            continue;
        }
        let incomplete = incomplete_members(prov);
        if !incomplete.is_empty() {
            out.push(finding(
                codes::INCOMPLETE_PROVENANCE,
                format!(
                    "the provenance of this {source} artifact is missing {}",
                    incomplete.join(" and ")
                ),
                &artifact.artifact_id,
                Some("/provenance".to_owned()),
            ));
        }
    }
    out
}

fn incomplete_members(prov: &ArtifactProvenance) -> Vec<&'static str> {
    if matches!(prov.source, ProvenanceSource::AuthoringSdk) {
        return if missing(prov.source_path.as_deref()) {
            vec!["sourcePath"]
        } else {
            Vec::new()
        };
    }
    let mut members = Vec::new();
    if !matches!(prov.source, ProvenanceSource::System) && missing(prov.actor_id.as_deref()) {
        members.push("actorId");
    }
    if missing(prov.created_at.as_deref()) {
        members.push("createdAt");
    }
    members
}

fn missing(member: Option<&str>) -> bool {
    member.is_none_or(|v| v.trim().is_empty())
}

const fn source_name(source: &ProvenanceSource) -> &'static str {
    match source {
        ProvenanceSource::AuthoringSdk => "authoring_sdk",
        ProvenanceSource::Agent => "agent",
        ProvenanceSource::Migration => "migration",
        ProvenanceSource::Import => "import",
        ProvenanceSource::System => "system",
    }
}
