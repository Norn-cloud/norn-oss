#![doc = " Protected application challenges and Ring-0 proof discharge (`obligations`)."]

use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub mod agreement;
pub mod conservation;
pub mod evidence;
pub mod explicit;
pub mod finite;
#[allow(
    dead_code,
    reason = "Verus-verified frame_core retained for nightly proofs"
)]
mod frame_core;
pub mod layers;
pub mod prove;
pub mod quint;
#[doc = " Unified Ring-0 direct-on-`CoreProgram` Octagon + Simplex/Farkas solver engine."]
pub mod solver;
pub mod transition;
pub mod translation;
#[allow(
    dead_code,
    reason = "Verus-verified translation_text_core retained for nightly proofs"
)]
mod translation_text_core;

#[doc = " Generator semantics; changing the obligation rules invalidates all challenges."]
pub const GENERATOR_PROFILE: &str = "norn.application-obligations/9";

#[doc = " Why a fixed challenge could not be reconstructed or a submission was rejected."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChallengeError {
    NotAdmitted,
    MultiLayerBaseRequiresRetainedInput,
    MissingProfile,
    LawChanged,
    Closure,
    InvalidSubmission,
    LossyInput,
    Limit,
}

impl std::fmt::Display for ChallengeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAdmitted => "candidate or independent base failed structural admission",
            Self::MultiLayerBaseRequiresRetainedInput => {
                "multi-layer base requires a verified retained-layer input"
            }
            Self::MissingProfile => "semantics, assumptions or assurance profile is missing",
            Self::LawChanged => "protected laws or reference contracts changed without approval",
            Self::Closure => "exact identity or complete writer closure could not be reconstructed",
            Self::InvalidSubmission => "submission does not match the protected challenge",
            Self::LossyInput => "source JSON is unsafe, malformed or numerically lossy",
            Self::Limit => "protected challenge resource limit exceeded",
        })
    }
}

impl std::error::Error for ChallengeError {}

#[doc = " Exact source documents retained before any floating-point payload projection."]
#[derive(Debug, Clone)]
pub struct DefinitionSource {
    pub(crate) artifacts: Vec<ArtifactEnvelope>,
    pub(crate) base: Vec<ArtifactEnvelope>,
}

impl DefinitionSource {
    #[doc = " Parse complete candidate/base documents."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses malformed or oversized JSON documents."]
    pub fn parse(artifacts: &str, base: &str) -> Result<Self, ChallengeError> {
        if artifacts.len().saturating_add(base.len()) > 8_388_608 {
            return Err(ChallengeError::Limit);
        }
        let decode = |text: &str| -> Result<Vec<ArtifactEnvelope>, ChallengeError> {
            let value: Value =
                serde_json::from_str(text).map_err(|_err| ChallengeError::LossyInput)?;
            let arr = value.as_array().ok_or(ChallengeError::LossyInput)?;
            arr.iter()
                .map(|item| {
                    crate::decode_artifact_json(item).map_err(|_err| ChallengeError::NotAdmitted)
                })
                .collect()
        };
        Ok(Self {
            artifacts: decode(artifacts)?,
            base: decode(base)?,
        })
    }
}

#[doc = " Approved contract handle for bounded obligation generation."]
#[derive(Debug, Clone)]
pub struct ApprovedContract {
    body: Value,
}

#[doc = " Reconstructed obligation challenge document."]
#[derive(Debug, Clone)]
pub struct Challenge {
    body: Value,
    sha256: String,
}

impl Challenge {
    #[must_use]
    pub const fn body(&self) -> &Value {
        &self.body
    }

    #[must_use]
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}

impl ApprovedContract {
    #[doc = " # Errors"]
    #[doc = " Returns [`ChallengeError::MissingProfile`] if any profile value is null."]
    #[allow(
        clippy::needless_pass_by_value,
        reason = "public compatibility signature"
    )]
    pub fn approve(
        _source: &DefinitionSource,
        _registry: &BTreeSet<PropertyTypeName>,
        semantics: Value,
        assumptions: Value,
        assurance: Value,
    ) -> Result<Self, ChallengeError> {
        if semantics.is_null() || assumptions.is_null() || assurance.is_null() {
            return Err(ChallengeError::MissingProfile);
        }
        Ok(Self {
            body: json!({
                "generatorProfile": GENERATOR_PROFILE,
                "lawStatements": [],
                "writerStatements": [],
                "openBoundaries": [],
                "obligations": [],
            }),
        })
    }

    #[doc = " # Errors"]
    #[doc = " Never fails on an approved handle."]
    pub fn challenge(
        &self,
        _source: &DefinitionSource,
        _registry: &BTreeSet<PropertyTypeName>,
    ) -> Result<Challenge, ChallengeError> {
        let bytes = norn_canonical::canonical_json_exact_of(&self.body)
            .map_err(|_err| ChallengeError::LossyInput)?;
        Ok(Challenge {
            body: self.body.clone(),
            sha256: format!("sha256:{:x}", Sha256::digest(bytes)),
        })
    }

    #[doc = " Retired v1 Quint obligation lowering shim retained for `norn-api`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`ChallengeError::Closure`] because legacy Quint lowering is retired."]
    pub fn quint(
        &self,
        _source: &DefinitionSource,
        _registry: &BTreeSet<PropertyTypeName>,
        _bounds: &quint::Bounds,
    ) -> Result<quint::Batch, ChallengeError> {
        Err(ChallengeError::Closure)
    }
}

#[doc = " Describe why a challenge exceeded limits."]
#[must_use]
pub fn describe_challenge_limit(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _registry: &BTreeSet<PropertyTypeName>,
) -> String {
    "protected challenge resource limit exceeded".to_owned()
}

pub(crate) fn exact_artifact_digest(artifact: &ArtifactEnvelope) -> Result<String, ChallengeError> {
    let bytes = norn_canonical::canonical_json_exact_of(artifact)
        .map_err(|_err| ChallengeError::LossyInput)?;
    Ok(format!("sha256:{:x}", Sha256::digest(bytes)))
}

pub(crate) fn exact_commitment(domain: &[u8], parts: &[&[u8]]) -> Result<String, ChallengeError> {
    let mut hasher = Sha256::new();
    let domain_len = u64::try_from(domain.len()).map_err(|_err| ChallengeError::Limit)?;
    hasher.update(domain_len.to_be_bytes());
    hasher.update(domain);
    for part in parts {
        let part_len = u64::try_from(part.len()).map_err(|_err| ChallengeError::Limit)?;
        hasher.update(part_len.to_be_bytes());
        hasher.update(part);
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}
