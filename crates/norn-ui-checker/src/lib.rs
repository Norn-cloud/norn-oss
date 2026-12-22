#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types)]

pub mod coverage;

use norn_checker::{
    CheckedArtifactSet, Diagnostic, EntityArtifactSetContext, ReceiptError, ReceiptSources,
    ReceiptVersion,
};
use norn_ir::{ArtifactEnvelope, ResourceLimitProfile};

#[must_use]
pub fn check_artifact(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    norn_checker::check_artifact(artifact)
}

#[must_use]
pub fn check_artifact_set(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    norn_checker::check_artifact_set(artifacts, context)
}

pub fn check_artifact_set_with_receipt(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
) -> Result<CheckedArtifactSet, ReceiptError> {
    norn_checker::check_artifact_set_with_receipt(artifacts, context, limits)
}

pub fn check_artifact_set_with_verified_receipt(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    version: &ReceiptVersion,
) -> Result<CheckedArtifactSet, ReceiptError> {
    norn_checker::check_artifact_set_with_verified_receipt(artifacts, context, limits, version)
}

pub fn check_artifact_set_for_install(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    verified_active: Option<&ReceiptVersion>,
) -> Result<CheckedArtifactSet, ReceiptError> {
    norn_checker::check_artifact_set_for_install(artifacts, context, limits, verified_active)
}
