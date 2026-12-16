use norn_ir::{ArtifactEnvelope, ResourceLimitProfile};

use super::{
    CheckedArtifactSet, ReceiptCheckRequest, ReceiptError, ReceiptSources, ReceiptVersion,
    check_artifact_set_with_profile, invalid_receipt,
};
use crate::Diagnostic;
use crate::entity_artifacts::EntityArtifactSetContext;

pub type SetCheck = fn(&[ArtifactEnvelope], &EntityArtifactSetContext<'_>) -> Vec<Diagnostic>;

pub fn check_artifact_set_with_verified_receipt_by(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    version: &ReceiptVersion,
    check: SetCheck,
) -> Result<CheckedArtifactSet, ReceiptError> {
    if version.semantic_artifact_set != artifacts.identity {
        return Err(invalid_receipt(
            "verified receipt profile does not bind the supplied artifact set",
        ));
    }
    let context = artifacts.validated_context(context)?;
    check_artifact_set_with_profile(ReceiptCheckRequest {
        artifacts: &artifacts.artifacts,
        context: &context,
        limits,
        artifact_set: artifacts.identity.clone(),
        identifier_profile: &version.identifier_profile,
        source_spans: Some(&artifacts.source_spans),
        retained: true,
        check,
    })
}
