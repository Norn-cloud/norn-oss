//! Stateless, byte-oriented worker primitives. The host owns transport, tenant
//! authorization, scheduling, and persistence.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod media;
pub mod parsers;
pub mod utilities;

const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXPANDED_BYTES: usize = 128 * 1024 * 1024;

/// SHA-256 and length of the exact evidence bytes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EvidenceProvenance {
    pub sha256: String,
    pub byte_len: usize,
}

impl EvidenceProvenance {
    /// Hashes the bytes without text normalization or container decoding.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            sha256: format!("{:x}", Sha256::digest(bytes)),
            byte_len: bytes.len(),
        }
    }
}

/// A reproducible description of a semantic detail omitted or approximated.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Loss {
    pub kind: LossKind,
    pub location: String,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LossKind {
    EncodingReplacement,
    DetectedEncoding,
    Layout,
    Metadata,
    RaggedRow,
    UnsupportedContent,
    VisionRequired,
    Precision,
    Resampled,
}

/// A parsed value with its input digest and any semantic extraction losses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Parsed<T> {
    pub value: T,
    pub source: EvidenceProvenance,
    pub losses: Vec<Loss>,
}

impl<T> Parsed<T> {
    pub(crate) fn new(bytes: &[u8], value: T, losses: Vec<Loss>) -> Self {
        Self {
            value,
            source: EvidenceProvenance::of(bytes),
            losses,
        }
    }
}

/// Output bytes and the digest of each side of a transform.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Artifact {
    pub bytes: Vec<u8>,
    pub source: EvidenceProvenance,
    pub output: EvidenceProvenance,
    pub losses: Vec<Loss>,
}

impl Artifact {
    pub(crate) fn new(source: &[u8], bytes: Vec<u8>, losses: Vec<Loss>) -> Self {
        Self::from_provenance(EvidenceProvenance::of(source), bytes, losses)
    }

    pub(crate) fn from_provenance(
        source: EvidenceProvenance,
        bytes: Vec<u8>,
        losses: Vec<Loss>,
    ) -> Self {
        Self {
            output: EvidenceProvenance::of(&bytes),
            bytes,
            source,
            losses,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("invalid {format}: {detail}")]
    Invalid {
        format: &'static str,
        detail: String,
    },
    #[error("worker limit exceeded: {0}")]
    Limit(&'static str),
    #[error("evidence integrity check failed: {0}")]
    Integrity(&'static str),
}

pub type Result<T> = std::result::Result<T, WorkerError>;

pub(crate) fn invalid(format: &'static str, detail: impl std::fmt::Display) -> WorkerError {
    WorkerError::Invalid {
        format,
        detail: detail.to_string(),
    }
}

pub(crate) fn limit_input(bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(WorkerError::Limit("input bytes"));
    }
    Ok(())
}

pub(crate) fn loss(kind: LossKind, location: impl Into<String>, detail: impl Into<String>) -> Loss {
    Loss {
        kind,
        location: location.into(),
        detail: detail.into(),
    }
}

pub(crate) trait ResultExt<T> {
    fn or_invalid(self, format: &'static str) -> Result<T>;
}

impl<T, E: std::fmt::Display> ResultExt<T> for std::result::Result<T, E> {
    fn or_invalid(self, format: &'static str) -> Result<T> {
        self.map_err(|error| invalid(format, error))
    }
}

pub(crate) fn canonical_json<T: Serialize>(format: &'static str, value: &T) -> Result<Vec<u8>> {
    norn_canonical::canonical_json_exact_of(value).or_invalid(format)
}
