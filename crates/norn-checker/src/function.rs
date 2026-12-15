//! Minimal compatibility shim for retired legacy function manifest/receipt checks (`norn-checker-wasm`).

use norn_ir::function::{Digest, FunctionInvocation, FunctionManifest, FunctionReceipt};
use norn_ir::{DiagnosticRemediation, DiagnosticSeverity};

use crate::{Diagnostic, DiagnosticCode, Span};

const INVALID_DOCUMENT: &str = "function.validation.invalid_document";

/// An admitted manifest and its identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedFunction {
    pub manifest: FunctionManifest,
    pub digest: Digest,
    pub execution_profile: Digest,
}

fn err_diag(message: String) -> Vec<Diagnostic> {
    vec![Diagnostic {
        code: DiagnosticCode::new(INVALID_DOCUMENT),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer("")),
        artifact_id: None,
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
        witness: None,
    }]
}

/// # Errors
/// Returns a decode diagnostic on invalid JSON.
pub fn decode_function_manifest(text: &str) -> Result<FunctionManifest, Vec<Diagnostic>> {
    serde_json::from_str(text).map_err(|e| err_diag(format!("invalid Function manifest: {e}")))
}

/// # Errors
/// Returns a decode diagnostic on invalid JSON.
pub fn decode_function_invocation(text: &str) -> Result<FunctionInvocation, Vec<Diagnostic>> {
    serde_json::from_str(text).map_err(|e| err_diag(format!("invalid Function invocation: {e}")))
}

/// # Errors
/// Returns a decode diagnostic on invalid JSON.
pub fn decode_function_receipt(text: &str) -> Result<FunctionReceipt, Vec<Diagnostic>> {
    serde_json::from_str(text).map_err(|e| err_diag(format!("invalid Function receipt: {e}")))
}

/// # Errors
/// Returns a diagnostic if canonical digests cannot be computed.
pub fn admit_function_manifest(
    manifest: &FunctionManifest,
) -> Result<AdmittedFunction, Vec<Diagnostic>> {
    let digest = manifest
        .content_digest()
        .map_err(|e| err_diag(format!("manifest cannot be canonicalized: {e}")))?;
    let execution_profile = manifest
        .execution_profile_digest()
        .map_err(|e| err_diag(format!("manifest cannot be canonicalized: {e}")))?;
    Ok(AdmittedFunction {
        manifest: manifest.clone(),
        digest,
        execution_profile,
    })
}

#[must_use]
pub const fn check_function_invocation(
    _invocation: &FunctionInvocation,
    _admitted: &AdmittedFunction,
) -> Vec<Diagnostic> {
    Vec::new()
}

#[must_use]
pub const fn check_function_receipt(
    _receipt: &FunctionReceipt,
    _invocation: &FunctionInvocation,
    _admitted: &AdmittedFunction,
) -> Vec<Diagnostic> {
    Vec::new()
}
