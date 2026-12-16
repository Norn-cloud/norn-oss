#![doc = " `norn-ui-checker`: Ring-1 admission facade composed over Ring-0 `norn-checker`."]
#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types)]

use norn_checker::{
    CheckedArtifactSet, Diagnostic, EntityArtifactSetContext, ReceiptError, ReceiptSources,
    ReceiptVersion,
};
use norn_ir::{ArtifactEnvelope, ResourceLimitProfile};

#[doc = " Check one artifact envelope via Ring-0 `norn-checker`."]
#[must_use]
pub fn check_artifact(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    norn_checker::check_artifact(artifact)
}

#[doc = " Check an artifact set via Ring-0 `norn-checker`."]
#[must_use]
pub fn check_artifact_set(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    norn_checker::check_artifact_set(artifacts, context)
}

#[doc = " Check an artifact set and issue a canonical admission receipt."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`ReceiptError`] on hashing or canonicalization failure."]
pub fn check_artifact_set_with_receipt(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
) -> Result<CheckedArtifactSet, ReceiptError> {
    norn_checker::check_artifact_set_with_receipt(artifacts, context, limits)
}

#[doc = " Re-check an artifact set against a verified receipt."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`ReceiptError`] if verification or hashing fails."]
pub fn check_artifact_set_with_verified_receipt(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    version: &ReceiptVersion,
) -> Result<CheckedArtifactSet, ReceiptError> {
    norn_checker::check_artifact_set_with_verified_receipt(artifacts, context, limits, version)
}

#[doc = " Check an install candidate, preserving a verified receipt's profile when unchanged."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`ReceiptError`] if verification or hashing fails."]
pub fn check_artifact_set_for_install(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    verified_active: Option<&ReceiptVersion>,
) -> Result<CheckedArtifactSet, ReceiptError> {
    norn_checker::check_artifact_set_for_install(artifacts, context, limits, verified_active)
}
