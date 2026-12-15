//! Minimal compatibility shim for legacy inline layout extraction.

use crate::{Diagnostic, DiagnosticCode, Span};
use norn_ir::{
    ArtifactEnvelope, DiagnosticRemediation, DiagnosticSeverity, LayoutSidecar, RuntimeValue,
};

/// One artifact prepared for admission from exact runtime JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedArtifact {
    pub artifact: ArtifactEnvelope,
    pub source: RuntimeValue,
    pub layout: LayoutSidecar,
}

fn invalid_source_diagnostic(message: String) -> Diagnostic {
    Diagnostic {
        code: DiagnosticCode::new(crate::codes::IR_INVALID_ARTIFACT),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer("")),
        artifact_id: None,
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
        witness: None,
    }
}

/// Decode an artifact envelope from exact runtime JSON without legacy layout extraction.
///
/// # Errors
/// Returns envelope decode diagnostics.
pub fn prepare_artifact_source(source: RuntimeValue) -> Result<PreparedArtifact, Vec<Diagnostic>> {
    let bytes = source.canonical_json().map_err(|error| {
        vec![invalid_source_diagnostic(format!(
            "artifact source cannot be canonicalized: {error}"
        ))]
    })?;
    let document = serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|error| {
        vec![invalid_source_diagnostic(format!(
            "artifact source cannot be decoded: {error}"
        ))]
    })?;
    let artifact = crate::decode_artifact_json(&document).map_err(|legacy| {
        legacy
            .into_iter()
            .map(|diagnostic| Diagnostic::from_legacy_in(diagnostic, &document))
            .collect::<Vec<_>>()
    })?;
    Ok(PreparedArtifact {
        artifact,
        source,
        layout: LayoutSidecar::default(),
    })
}

/// Compatibility no-op inline layout extractor retained for `norn-cell`.
///
/// # Errors
/// Never fails on canonical v2/v3 artifacts.
pub fn extract_inline_layout(_source: &mut RuntimeValue) -> Result<LayoutSidecar, Vec<Diagnostic>> {
    Ok(LayoutSidecar::default())
}
