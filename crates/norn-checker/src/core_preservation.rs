//! Core-preservation profile pin builder (`PROFILE-PIN-1`).

pub mod profile;

use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactPayload, LawIR};

use crate::Diagnostic;
use crate::entity_artifacts::EntityArtifactSetContext;

pub(crate) fn decode_law(artifact: &ArtifactEnvelope) -> Option<LawIR> {
    if !matches!(artifact.payload, ArtifactPayload::Law(_)) {
        return None;
    }
    serde_json::to_value(artifact.payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

pub(crate) fn decode_action(artifact: &ArtifactEnvelope) -> Option<ActionRoot> {
    if !matches!(artifact.payload, ArtifactPayload::Action(_)) {
        return None;
    }
    serde_json::to_value(artifact.payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

/// Retired v1 core-preservation pass; retained as a no-op compatibility entry point.
#[must_use]
pub const fn check_core_preservation_set(
    _artifacts: &[ArtifactEnvelope],
    _context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    Vec::new()
}
