use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub mod agreement;
pub mod conservation;
pub mod evidence;
pub mod explicit;
pub mod finite;
pub(crate) mod frame_core;
pub mod layers;
pub mod prove;
pub mod quint;
pub mod solver;
pub mod transition;
pub mod translation;
pub(crate) mod translation_text_core;

#[must_use]
pub(crate) const fn text_format_tag(
    format: norn_ir::TextFormat,
) -> translation_text_core::TextFormatTag {
    match format {
        norn_ir::TextFormat::Uuid => translation_text_core::TextFormatTag::Uuid,
        norn_ir::TextFormat::Email => translation_text_core::TextFormatTag::Email,
        norn_ir::TextFormat::Uri => translation_text_core::TextFormatTag::Uri,
    }
}

pub const GENERATOR_PROFILE: &str = "norn.application-obligations/58";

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

#[derive(Debug, Clone)]
pub struct DefinitionSource {
    pub(crate) artifacts: Vec<ArtifactEnvelope>,
    pub(crate) base: Vec<ArtifactEnvelope>,
}

#[derive(Debug, Clone, Copy)]
pub struct SummarySource<'a> {
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
}

impl<'a> From<&'a DefinitionSource> for SummarySource<'a> {
    fn from(source: &'a DefinitionSource) -> Self {
        Self {
            artifacts: &source.artifacts,
            base: &source.base,
        }
    }
}

impl<'a> SummarySource<'a> {
    pub fn from_admission(
        sources: &'a crate::ReceiptSources,
        receipt: &crate::CheckReceipt,
    ) -> Result<Self, ChallengeError> {
        if !receipt.admitted || sources.identity() != &receipt.artifact_set {
            return Err(ChallengeError::NotAdmitted);
        }
        Ok(Self {
            artifacts: sources.artifacts(),
            base: sources.base(),
        })
    }

    fn build_body(
        self,
        registry: &BTreeSet<PropertyTypeName>,
        tenant: Option<crate::TenantLayer<'_>>,
        semantics: Value,
        assumptions: Value,
        assurance: Value,
    ) -> Result<Value, ChallengeError> {
        let mut body = crate::v2_ext::intent::challenge(self.artifacts, self.base, registry)?;
        let fields = body.as_object_mut().ok_or(ChallengeError::LossyInput)?;
        fields.insert(
            "registry".into(),
            serde_json::to_value(registry).map_err(|_err| ChallengeError::LossyInput)?,
        );
        if let Some(layer) = tenant {
            fields.insert(
                "tenant".into(),
                serde_json::json!([layer.tenant_id, layer.namespace]),
            );
        }
        fields.insert("semantics".into(), semantics);
        fields.insert("assumptions".into(), assumptions);
        fields.insert("assurance".into(), assurance);
        Ok(body)
    }
}

impl DefinitionSource {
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

#[derive(Debug, Clone)]
pub struct ApprovedContract {
    body: Value,
}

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
    pub fn approve(
        source: &DefinitionSource,
        registry: &BTreeSet<PropertyTypeName>,
        semantics: Value,
        assumptions: Value,
        assurance: Value,
    ) -> Result<Self, ChallengeError> {
        if semantics.is_null() || assumptions.is_null() || assurance.is_null() {
            return Err(ChallengeError::MissingProfile);
        }
        let context = crate::EntityArtifactSetContext {
            base: &source.base,
            registry,
            tenant: None,
        };
        if crate::check_artifact_set(&source.artifacts, &context)
            .iter()
            .any(crate::Diagnostic::is_error)
        {
            return Err(ChallengeError::NotAdmitted);
        }
        let body = SummarySource::from(source).build_body(
            registry,
            None,
            semantics,
            assumptions,
            assurance,
        )?;
        Ok(Self { body })
    }

    pub fn challenge(
        &self,
        source: &DefinitionSource,
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Result<Challenge, ChallengeError> {
        let current = crate::receipt::ArtifactSetRef::of(&source.artifacts, &source.base)
            .map_err(|_err| ChallengeError::LossyInput)?;
        if self
            .body
            .pointer("/intent/artifactSetSha256")
            .and_then(Value::as_str)
            != Some(current.sha256.as_str())
            || self.body.get("registry")
                != Some(&serde_json::to_value(registry).map_err(|_err| ChallengeError::LossyInput)?)
        {
            return Err(ChallengeError::LawChanged);
        }
        let bytes = norn_canonical::canonical_json_exact_of(&self.body)
            .map_err(|_err| ChallengeError::LossyInput)?;
        Ok(Challenge {
            body: self.body.clone(),
            sha256: format!("sha256:{:x}", Sha256::digest(bytes)),
        })
    }

    pub fn quint(
        &self,
        _source: &DefinitionSource,
        _registry: &BTreeSet<PropertyTypeName>,
        _bounds: &quint::Bounds,
    ) -> Result<quint::Batch, ChallengeError> {
        Err(ChallengeError::Closure)
    }
}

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
