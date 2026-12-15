//! Read-only explanation projection over admitted definitions.

use norn_ir::ArtifactEnvelope;
use norn_ir::explain::{ExplainKind, ExplainOptions, ExplainReport};

use crate::{Diagnostic, DiagnosticCode, DiagnosticSeverity, EntityArtifactSetContext};

pub const UNKNOWN_SUBJECT: &str = "explain.selector.unknown_subject";

pub mod wording_codes {
    pub const UNKNOWN_LOCALE: &str = "law.wording.unknown_locale";
    pub const INVALID_LOCALE: &str = "law.wording.invalid_locale";
    pub const DUPLICATE_LOCALE: &str = "law.wording.duplicate_locale";
    pub const INCOMPLETE_LOCALE: &str = "law.wording.incomplete_locale";
}

fn refusal(code: &str, message: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message: message.into(),
        span: None,
        artifact_id: None,
        remediation: crate::RemediationHint::None,
    }]
}

/// Admit `artifacts` against `context` and project an explanation report.
///
/// # Errors
/// Returns admission or projection diagnostics.
pub fn explain(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    kind: ExplainKind,
    id: &str,
) -> Result<ExplainReport, Vec<Diagnostic>> {
    let findings: Vec<_> = crate::check_artifact_set(artifacts, context)
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect();
    if !findings.is_empty() {
        return Err(findings);
    }
    project_report(artifacts, context, kind, id)
}

/// Project an explanation report for an already-admitted artifact set.
///
/// # Errors
/// Returns a refusal diagnostic when the requested subject cannot be projected.
pub fn project_report(
    _artifacts: &[ArtifactEnvelope],
    _context: &EntityArtifactSetContext<'_>,
    _kind: ExplainKind,
    id: &str,
) -> Result<ExplainReport, Vec<Diagnostic>> {
    Err(refusal(
        UNKNOWN_SUBJECT,
        format!("subject '{id}' cannot be projected"),
    ))
}

/// Render optional locale wording onto an [`ExplainReport`].
///
/// # Errors
/// Never fails when no wording locale is requested.
pub fn render_wording(
    _report: &mut ExplainReport,
    _options: &ExplainOptions,
) -> Result<(), Vec<Diagnostic>> {
    Ok(())
}
