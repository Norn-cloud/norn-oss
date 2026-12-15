//! Deterministic ontology lint rules over an artifact set.

pub mod coverage;
pub mod duplicates;
pub mod fingerprint;
pub mod gaps;
pub mod mapping;
mod model;
pub mod naming;
pub mod provenance;
pub mod rules;
pub mod smells;

use norn_ir::{DiagnosticRemediation, DiagnosticSeverity};

pub use coverage::{
    IgnoredSourceField, MappingCoverage, MemberCoverage, MemberRef, MemberStatus, SourceRef,
};
pub use fingerprint::{StructuralFingerprint, fingerprint as structural_fingerprint};
pub use model::LintInput;
pub use rules::{LintRule, LintTier, RULES, Threshold};
pub use smells::LintThresholds;

use crate::{Diagnostic, DiagnosticCode, Span};
use model::LintSet;

/// Run every lint rule over `input` with the default [`LintThresholds`].
#[must_use]
pub fn lint_artifact_set(input: &LintInput<'_>) -> Vec<Diagnostic> {
    lint_artifact_set_with(input, &LintThresholds::default())
}

/// Run every lint rule over `input` with explicit smell thresholds.
#[must_use]
pub fn lint_artifact_set_with(
    input: &LintInput<'_>,
    thresholds: &LintThresholds,
) -> Vec<Diagnostic> {
    let set = LintSet::new(input);
    let mut out = naming::lint_naming(&set);
    out.extend(duplicates::lint_duplicates(&set));
    out.extend(provenance::lint_provenance(&set));
    out.extend(mapping::lint_mapping_coverage(&set));
    out.extend(smells::lint_smells(&set, thresholds));
    out.extend(gaps::lint_gaps(&set));
    out
}

/// Run only the mapping-coverage lint rules (`NORN-MAP-001`..`NORN-MAP-003`).
#[must_use]
pub fn lint_mapping_coverage_only(input: &LintInput<'_>) -> Vec<Diagnostic> {
    mapping::lint_mapping_coverage(&LintSet::new(input))
}

/// Lowest severity that fails a lint run (`--fail-severity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FailSeverity {
    #[default]
    Error,
    Warning,
    Info,
    Never,
}

impl FailSeverity {
    /// Parse `error`, `warning` (`warn`), `info`, or `never`.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "error" => Some(Self::Error),
            "warning" | "warn" => Some(Self::Warning),
            "info" => Some(Self::Info),
            "never" => Some(Self::Never),
            _ => None,
        }
    }

    #[must_use]
    pub const fn fails_on(self, severity: &DiagnosticSeverity) -> bool {
        match self {
            Self::Error => matches!(severity, DiagnosticSeverity::Error),
            Self::Warning => matches!(
                severity,
                DiagnosticSeverity::Error | DiagnosticSeverity::Warning
            ),
            Self::Info => true,
            Self::Never => false,
        }
    }

    #[must_use]
    pub fn fails(self, findings: &[Diagnostic]) -> bool {
        findings.iter().any(|f| self.fails_on(&f.severity))
    }
}

fn finding(
    code: &'static str,
    message: String,
    artifact_id: &str,
    pointer: Option<String>,
) -> Diagnostic {
    let severity =
        crate::codes::lookup(code).map_or(DiagnosticSeverity::Error, |e| e.severity.clone());
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity,
        message,
        span: pointer.map(Span::pointer),
        artifact_id: Some(artifact_id.to_owned()),
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}
