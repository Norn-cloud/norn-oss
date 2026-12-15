//! Compact table-driven ontology lint rules over an artifact set.

pub mod coverage;

use std::collections::BTreeSet;

use norn_ir::v2::core::{Literal, Op};
use norn_ir::{ArtifactEnvelope, ArtifactKind, DiagnosticRemediation, DiagnosticSeverity, LawIR};

pub use coverage::{
    IgnoredSourceField, MappingCoverage, MemberCoverage, MemberRef, MemberStatus, SourceRef,
};

use crate::{Diagnostic, DiagnosticCode, Span};

/// Input to [`lint_artifact_set`].
#[derive(Debug, Clone, Copy)]
pub struct LintInput<'a> {
    /// Candidate artifacts to lint.
    pub artifacts: &'a [ArtifactEnvelope],
    /// Installed base artifacts visible to candidates.
    pub base: &'a [ArtifactEnvelope],
    /// Static mapping coverage summaries.
    pub coverage: &'a [MappingCoverage],
}

/// Lowest severity that fails a lint run.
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

    /// Whether `severity` fails at this threshold.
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

    /// Whether any finding fails at this threshold.
    #[must_use]
    pub fn fails(self, findings: &[Diagnostic]) -> bool {
        findings.iter().any(|f| self.fails_on(&f.severity))
    }
}

/// Run deterministic table-driven lint rules over `input`.
#[must_use]
pub fn lint_artifact_set(input: &LintInput<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut seen_ids = BTreeSet::new();
    for artifact in input.artifacts {
        if !seen_ids.insert(artifact.artifact_id.as_str()) {
            out.push(finding(
                "ontology.lint.duplicate_artifact",
                format!("duplicate candidate artifactId {:?}", artifact.artifact_id),
                &artifact.artifact_id,
                Some("/artifactId".to_owned()),
            ));
        }
        if artifact.kind() == ArtifactKind::Law {
            lint_law_magic_constants(artifact, &mut out);
        }
    }
    let _ = (input.base.len(), input.coverage.len());
    out
}

fn lint_law_magic_constants(artifact: &ArtifactEnvelope, out: &mut Vec<Diagnostic>) {
    let Ok(law) = artifact.payload.to_json_value().decode::<LawIR>() else {
        return;
    };
    if !law.settings.is_empty() {
        return;
    }
    let norn_ir::LawResponse::Predicate { expression } = &law.response else {
        return;
    };
    let has_magic = expression.body.lets.iter().any(|binding| {
        let Op::Const { value } = &binding.op else {
            return false;
        };
        match value {
            Literal::Int(value) => !matches!(value, -1..=1 | 100),
            Literal::Decimal(dec) => !matches!(
                dec.as_str().trim_end_matches('0').trim_end_matches('.'),
                "" | "0" | "1" | "-1" | "100"
            ),
            Literal::Bool(_)
            | Literal::Text(_)
            | Literal::Enum(_)
            | Literal::Date(_)
            | Literal::None => false,
        }
    });
    if has_magic {
        out.push(finding(
            "ontology.lint.law_magic_constant",
            format!(
                "law {:?} compares against a literal threshold without declaring settings",
                law.id
            ),
            &artifact.artifact_id,
            Some("/payload/response/expression".to_owned()),
        ));
    }
}

fn finding(
    code: &'static str,
    message: String,
    artifact_id: &str,
    pointer: Option<String>,
) -> Diagnostic {
    let severity =
        crate::codes::lookup(code).map_or(DiagnosticSeverity::Warning, |e| e.severity.clone());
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
