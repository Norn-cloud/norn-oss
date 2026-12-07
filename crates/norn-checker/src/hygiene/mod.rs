//! Static ontology hygiene over canonical artifact envelopes.

mod actions;
mod egress;
mod health;
mod index;
mod lifecycles;
mod reachability;
mod similarity;
mod tree;
mod unused_deps;
mod usage;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, DiagnosticRemediation};

use crate::{Diagnostic, DiagnosticCode, DiagnosticSeverity, RemediationHint, Span};

pub use health::{HealthFinding, HealthFindingKind, OntologyHealthScore};

/// Format tag of [`HygieneReport::to_json_value`].
pub const HYGIENE_FORMAT: &str = "norn-checker/ontology-hygiene@1";

/// Whether the artifacts form a complete system or a reusable library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BundleMode {
    /// Consumers can supply missing uses. Skip closed-world use diagnostics.
    #[default]
    LibraryPack,
    /// The bundle contains its consumers. Report unused declarations.
    AssembledCell,
}

/// Controls the hygiene passes. Similarities are in (0, 1]; invalid values use 0.85.
#[derive(Debug, Clone)]
pub struct HygieneConfig {
    /// Whether closed-world checks are meaningful.
    pub bundle_mode: BundleMode,
    /// Minimum Jaccard overlap for actions' target property slots.
    pub mutation_similarity: f64,
    /// Minimum Jaccard overlap for objects' typed property slots.
    pub object_similarity: f64,
    /// Minimum normalized tree-edit similarity for decision and flow branches.
    pub branch_similarity: f64,
    /// HTTP host to certified connector artifact id. Host keys are case insensitive.
    pub certified_connector_hosts: BTreeMap<String, String>,
    /// Explicit egress exceptions keyed by (artifact id, canonical host).
    pub egress_waivers: BTreeSet<(String, String)>,
    /// Audit-only property overrides keyed by (object type, property id).
    pub audit_only: BTreeSet<(String, String)>,
    /// Additional intentional object or action distinctions keyed by either order of the pair.
    pub distinct_from: BTreeSet<(String, String)>,
    /// Field count above which an object is flagged.
    pub max_object_fields: usize,
    /// Dependency depth in edges above which a Law or Flow is flagged.
    pub max_dependency_depth: usize,
    /// Distinct adjacent artifacts above which splitting is flagged.
    pub max_coupling: usize,
}

impl Default for HygieneConfig {
    fn default() -> Self {
        Self {
            bundle_mode: BundleMode::LibraryPack,
            mutation_similarity: 0.85,
            object_similarity: 0.85,
            branch_similarity: 0.85,
            certified_connector_hosts: BTreeMap::new(),
            egress_waivers: BTreeSet::new(),
            audit_only: BTreeSet::new(),
            distinct_from: BTreeSet::new(),
            max_object_fields: 32,
            max_dependency_depth: 8,
            max_coupling: 12,
        }
    }
}

/// Stable diagnostics and measurements from one hygiene scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HygieneReport {
    /// Findings ordered by artifact id, code, location, and message.
    pub diagnostics: Vec<Diagnostic>,
    /// Health score, counts by diagnostic code, and structural findings.
    pub health: OntologyHealthScore,
}

impl HygieneReport {
    /// Whether this scan emitted no hygiene diagnostics and no structural health findings.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.diagnostics.is_empty() && self.health.findings.is_empty()
    }

    /// Serialize this report into the stable `norn-checker/ontology-hygiene@1` JSON envelope.
    #[must_use]
    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "format": HYGIENE_FORMAT,
            "count": self.diagnostics.len(),
            "diagnostics": self
                .diagnostics
                .iter()
                .map(Diagnostic::to_json)
                .collect::<Vec<_>>(),
            "health": self.health.to_json_value(),
        })
    }
}

/// Analyze one ontology bundle without evaluating rules or contacting connectors.
///
/// This is a static analysis over declared, locally visible uses. Admission remains
/// responsible for validating artifact shapes and resolving their external references.
#[must_use]
pub fn analyze_ontology_hygiene(
    artifacts: &[ArtifactEnvelope],
    config: &HygieneConfig,
) -> HygieneReport {
    let index = index::Bundle::new(artifacts);
    let mut diagnostics = Vec::new();
    let uses = usage::Uses::collect(&index, config.bundle_mode);
    if config.bundle_mode == BundleMode::AssembledCell {
        reachability::check(&index, &uses, config, &mut diagnostics);
        unused_deps::check(&index, &mut diagnostics);
    }
    lifecycles::check(&index, &uses, config.bundle_mode, &mut diagnostics);
    similarity::check(&index, config, &mut diagnostics);
    egress::check(&index, config, &mut diagnostics);
    diagnostics.sort_unstable_by(|a, b| {
        (
            &a.artifact_id,
            a.code.as_str(),
            a.span.as_ref().map(|span| &span.pointer),
            &a.message,
        )
            .cmp(&(
                &b.artifact_id,
                b.code.as_str(),
                b.span.as_ref().map(|span| &span.pointer),
                &b.message,
            ))
    });
    let health = health::score(&index, config, &diagnostics);
    HygieneReport {
        diagnostics,
        health,
    }
}

fn finding(
    id: &str,
    code: &str,
    severity: DiagnosticSeverity,
    span: Span,
    message: String,
) -> Diagnostic {
    Diagnostic {
        code: DiagnosticCode::new(code),
        severity,
        message,
        span: Some(span),
        artifact_id: Some(id.to_owned()),
        remediation: RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
        witness: None,
    }
}

fn warning(id: &str, code: &str, pointer: &str, message: String) -> Diagnostic {
    finding(
        id,
        code,
        DiagnosticSeverity::Warning,
        Span::pointer(pointer),
        message,
    )
}
