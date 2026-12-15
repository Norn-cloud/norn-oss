//! Minimal compatibility shim for retired flow source map validation.

use norn_ir::{ArtifactEnvelope, FlowSourceMap};

use crate::Diagnostic;

/// Retired v1 flow source map check; retained as a no-op shim for `norn-ui-checker`.
#[must_use]
pub fn validate_flow_source_map(
    _source_map: &FlowSourceMap,
    _candidates: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    Vec::new()
}
