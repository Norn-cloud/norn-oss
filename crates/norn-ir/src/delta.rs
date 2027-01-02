use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

use norn_canonical::{
    HashProfile, canonical_json_of, canonicalize_json, digest_of, hex, is_nfc_str,
};
use serde::{Deserialize, Serialize};

use crate::{ArtifactEnvelope, JsonValue};

pub const DEFINITION_MANIFEST_FORMAT: &str = "norn.defs.manifest/1";
pub const DEFINITION_DELTA_FORMAT: &str = "norn.defs.delta/1";

pub const MAX_DELTA_ENTRIES: usize = 8_192;
pub const MAX_DELTA_PUT_BYTES: usize = 4_194_304;
pub const MAX_DELTA_TOTAL_PUT_BYTES: usize = 16_777_216;
pub const MAX_DELTA_JSON_DEPTH: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestEntry {
    pub artifact_id: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefinitionManifest {
    pub format: String,
    pub entries: Vec<ManifestEntry>,
    pub manifest_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DeltaEntry {
    Keep {
        artifact_id: String,
        sha256: String,
    },
    Put {
        artifact_id: String,
        sha256: String,
        canonical_json: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefinitionDelta {
    pub format: String,
    pub base_manifest_sha256: String,
    pub target_manifest_sha256: String,
    pub entries: Vec<DeltaEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeltaStats {
    pub total_entries: u64,
    pub kept_entries: u64,
    pub put_entries: u64,
    pub removed_entries: u64,
    pub put_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeltaError {
    InvalidFormat {
        expected: &'static str,
        found: String,
    },
    InvalidSha256 {
        field: &'static str,
    },
    InvalidArtifactId {
        artifact_id: String,
    },
    DuplicateArtifactId {
        artifact_id: String,
    },
    UnsortedEntries {
        previous: String,
        current: String,
    },
    EntryLimitExceeded {
        count: usize,
        max: usize,
    },
    NestingDepthExceeded {
        artifact_id: String,
        depth: usize,
        max: usize,
    },
    PutBytesExceeded {
        artifact_id: String,
        bytes: usize,
        max: usize,
    },
    TotalPutBytesExceeded {
        bytes: usize,
        max: usize,
    },
    BaseManifestMismatch {
        expected: String,
        actual: String,
    },
    TargetManifestMismatch {
        expected: String,
        actual: String,
    },
    MissingBaseArtifact {
        artifact_id: String,
    },
    BaseHashMismatch {
        artifact_id: String,
        expected: String,
        actual: String,
    },
    NonCanonicalPut {
        artifact_id: String,
    },
    PutHashMismatch {
        artifact_id: String,
        expected: String,
        actual: String,
    },
    PutEnvelopeDecode {
        artifact_id: String,
        detail: String,
    },
    PutArtifactIdMismatch {
        expected: String,
        found: String,
    },
    EnvelopeEncode {
        artifact_id: String,
        detail: String,
    },
    ManifestHashFailed {
        detail: String,
    },
}

impl fmt::Display for DeltaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat { expected, found } => {
                write!(f, "invalid format: expected {expected:?}, found {found:?}")
            }
            Self::InvalidSha256 { field } => {
                write!(f, "invalid lowercase sha256 hex in {field}")
            }
            Self::InvalidArtifactId { artifact_id } => {
                write!(
                    f,
                    "artifact id {artifact_id:?} must be non-empty NFC Unicode"
                )
            }
            Self::DuplicateArtifactId { artifact_id } => {
                write!(f, "duplicate artifact id {artifact_id:?}")
            }
            Self::UnsortedEntries { previous, current } => {
                write!(
                    f,
                    "entries out of canonical order: {previous:?} must precede {current:?}"
                )
            }
            Self::EntryLimitExceeded { count, max } => {
                write!(f, "entry count {count} exceeds maximum {max}")
            }
            Self::NestingDepthExceeded {
                artifact_id,
                depth,
                max,
            } => write!(
                f,
                "artifact {artifact_id:?} JSON nesting depth {depth} exceeds maximum {max}"
            ),
            Self::PutBytesExceeded {
                artifact_id,
                bytes,
                max,
            } => write!(
                f,
                "put payload for {artifact_id:?} is {bytes} bytes, exceeding limit {max}"
            ),
            Self::TotalPutBytesExceeded { bytes, max } => {
                write!(f, "total put payload {bytes} bytes exceeds limit {max}")
            }
            Self::BaseManifestMismatch { expected, actual } => write!(
                f,
                "base manifest mismatch: expected {expected}, actual {actual}"
            ),
            Self::TargetManifestMismatch { expected, actual } => write!(
                f,
                "target manifest mismatch: expected {expected}, actual {actual}"
            ),
            Self::MissingBaseArtifact { artifact_id } => {
                write!(f, "keep references missing base artifact {artifact_id:?}")
            }
            Self::BaseHashMismatch {
                artifact_id,
                expected,
                actual,
            } => write!(
                f,
                "base artifact {artifact_id:?} hash mismatch: expected {expected}, actual {actual}"
            ),
            Self::NonCanonicalPut { artifact_id } => {
                write!(
                    f,
                    "put payload for {artifact_id:?} is not canonical Norn1 JSON"
                )
            }
            Self::PutHashMismatch {
                artifact_id,
                expected,
                actual,
            } => write!(
                f,
                "put artifact {artifact_id:?} hash mismatch: expected {expected}, actual {actual}"
            ),
            Self::PutEnvelopeDecode {
                artifact_id,
                detail,
            } => write!(f, "failed to decode put artifact {artifact_id:?}: {detail}"),
            Self::PutArtifactIdMismatch { expected, found } => write!(
                f,
                "put artifact id mismatch: expected {expected:?}, found {found:?}"
            ),
            Self::EnvelopeEncode {
                artifact_id,
                detail,
            } => write!(f, "failed to encode artifact {artifact_id:?}: {detail}"),
            Self::ManifestHashFailed { detail } => {
                write!(f, "failed to hash definition manifest: {detail}")
            }
        }
    }
}

impl std::error::Error for DeltaError {}

fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn check_artifact_id(artifact_id: &str) -> Result<(), DeltaError> {
    if artifact_id.trim().is_empty() || !is_nfc_str(artifact_id) {
        return Err(DeltaError::InvalidArtifactId {
            artifact_id: artifact_id.to_owned(),
        });
    }
    Ok(())
}

fn check_envelope_depth(envelope: &ArtifactEnvelope) -> Result<(), DeltaError> {
    let mut stack: Vec<(&JsonValue, usize)> = envelope
        .payload
        .as_object_map()
        .values()
        .map(|value| (value, 2_usize))
        .collect();
    while let Some((value, parent_depth)) = stack.pop() {
        match value {
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
            JsonValue::Array(items) => {
                let next_depth = parent_depth.saturating_add(1);
                if next_depth > MAX_DELTA_JSON_DEPTH {
                    return Err(DeltaError::NestingDepthExceeded {
                        artifact_id: envelope.artifact_id.clone(),
                        depth: next_depth,
                        max: MAX_DELTA_JSON_DEPTH,
                    });
                }
                for item in items {
                    stack.push((item, next_depth));
                }
            }
            JsonValue::Object(entries) => {
                let next_depth = parent_depth.saturating_add(1);
                if next_depth > MAX_DELTA_JSON_DEPTH {
                    return Err(DeltaError::NestingDepthExceeded {
                        artifact_id: envelope.artifact_id.clone(),
                        depth: next_depth,
                        max: MAX_DELTA_JSON_DEPTH,
                    });
                }
                for child in entries.values() {
                    stack.push((child, next_depth));
                }
            }
        }
    }
    Ok(())
}

fn check_json_text_depth(artifact_id: &str, text: &str) -> Result<(), DeltaError> {
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else {
            match byte {
                b'"' => in_string = true,
                b'{' | b'[' => {
                    depth = depth.saturating_add(1);
                    if depth > MAX_DELTA_JSON_DEPTH {
                        return Err(DeltaError::NestingDepthExceeded {
                            artifact_id: artifact_id.to_owned(),
                            depth,
                            max: MAX_DELTA_JSON_DEPTH,
                        });
                    }
                }
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn check_entry_order(previous: Option<&str>, current: &str) -> Result<(), DeltaError> {
    check_artifact_id(current)?;
    if let Some(prev) = previous {
        match prev.cmp(current) {
            Ordering::Less => {}
            Ordering::Equal => {
                return Err(DeltaError::DuplicateArtifactId {
                    artifact_id: current.to_owned(),
                });
            }
            Ordering::Greater => {
                return Err(DeltaError::UnsortedEntries {
                    previous: prev.to_owned(),
                    current: current.to_owned(),
                });
            }
        }
    }
    Ok(())
}

fn envelope_sha256(envelope: &ArtifactEnvelope) -> Result<String, DeltaError> {
    check_artifact_id(&envelope.artifact_id)?;
    check_envelope_depth(envelope)?;
    let digest =
        digest_of(HashProfile::Norn1, envelope).map_err(|error| DeltaError::EnvelopeEncode {
            artifact_id: envelope.artifact_id.clone(),
            detail: error.to_string(),
        })?;
    Ok(hex::encode(&digest))
}

fn compute_manifest_sha256(entries: &[ManifestEntry]) -> Result<String, DeltaError> {
    let digest =
        digest_of(HashProfile::Norn1, &(DEFINITION_MANIFEST_FORMAT, entries)).map_err(|error| {
            DeltaError::ManifestHashFailed {
                detail: error.to_string(),
            }
        })?;
    Ok(hex::encode(&digest))
}

type EnvelopeIndex<'a> = BTreeMap<&'a str, (&'a ArtifactEnvelope, String)>;

fn index_envelopes(
    envelopes: &[ArtifactEnvelope],
) -> Result<(EnvelopeIndex<'_>, String), DeltaError> {
    if envelopes.len() > MAX_DELTA_ENTRIES {
        return Err(DeltaError::EntryLimitExceeded {
            count: envelopes.len(),
            max: MAX_DELTA_ENTRIES,
        });
    }
    let mut index = BTreeMap::new();
    for envelope in envelopes {
        check_artifact_id(&envelope.artifact_id)?;
        if index.contains_key(envelope.artifact_id.as_str()) {
            return Err(DeltaError::DuplicateArtifactId {
                artifact_id: envelope.artifact_id.clone(),
            });
        }
        let sha256 = envelope_sha256(envelope)?;
        index.insert(envelope.artifact_id.as_str(), (envelope, sha256));
    }
    let manifest_entries: Vec<ManifestEntry> = index
        .iter()
        .map(|(&artifact_id, (_, sha256))| ManifestEntry {
            artifact_id: artifact_id.to_owned(),
            sha256: sha256.clone(),
        })
        .collect();
    let manifest_sha256 = compute_manifest_sha256(&manifest_entries)?;
    Ok((index, manifest_sha256))
}

pub fn envelope_canonical_json_and_sha256(
    envelope: &ArtifactEnvelope,
) -> Result<(String, String), DeltaError> {
    check_artifact_id(&envelope.artifact_id)?;
    check_envelope_depth(envelope)?;
    let bytes = canonical_json_of(envelope).map_err(|error| DeltaError::EnvelopeEncode {
        artifact_id: envelope.artifact_id.clone(),
        detail: error.to_string(),
    })?;
    let canonical_json = String::from_utf8(bytes).map_err(|error| DeltaError::EnvelopeEncode {
        artifact_id: envelope.artifact_id.clone(),
        detail: error.to_string(),
    })?;
    let sha256 = HashProfile::Norn1.hash_canonical_bytes(canonical_json.as_bytes());
    Ok((canonical_json, sha256))
}

pub fn build_manifest(envelopes: &[ArtifactEnvelope]) -> Result<DefinitionManifest, DeltaError> {
    if envelopes.len() > MAX_DELTA_ENTRIES {
        return Err(DeltaError::EntryLimitExceeded {
            count: envelopes.len(),
            max: MAX_DELTA_ENTRIES,
        });
    }
    let mut indexed = BTreeMap::new();
    for envelope in envelopes {
        check_artifact_id(&envelope.artifact_id)?;
        if indexed.contains_key(envelope.artifact_id.as_str()) {
            return Err(DeltaError::DuplicateArtifactId {
                artifact_id: envelope.artifact_id.clone(),
            });
        }
        let sha256 = envelope_sha256(envelope)?;
        indexed.insert(envelope.artifact_id.as_str(), sha256);
    }
    let entries: Vec<ManifestEntry> = indexed
        .into_iter()
        .map(|(artifact_id, sha256)| ManifestEntry {
            artifact_id: artifact_id.to_owned(),
            sha256,
        })
        .collect();
    let manifest_sha256 = compute_manifest_sha256(&entries)?;
    Ok(DefinitionManifest {
        format: DEFINITION_MANIFEST_FORMAT.to_owned(),
        entries,
        manifest_sha256,
    })
}

pub fn verify_manifest(manifest: &DefinitionManifest) -> Result<(), DeltaError> {
    if manifest.format != DEFINITION_MANIFEST_FORMAT {
        return Err(DeltaError::InvalidFormat {
            expected: DEFINITION_MANIFEST_FORMAT,
            found: manifest.format.clone(),
        });
    }
    if manifest.entries.len() > MAX_DELTA_ENTRIES {
        return Err(DeltaError::EntryLimitExceeded {
            count: manifest.entries.len(),
            max: MAX_DELTA_ENTRIES,
        });
    }
    if !is_valid_sha256_hex(&manifest.manifest_sha256) {
        return Err(DeltaError::InvalidSha256 {
            field: "manifestSha256",
        });
    }
    let mut previous: Option<&str> = None;
    for entry in &manifest.entries {
        check_entry_order(previous, &entry.artifact_id)?;
        previous = Some(entry.artifact_id.as_str());
        if !is_valid_sha256_hex(&entry.sha256) {
            return Err(DeltaError::InvalidSha256 {
                field: "entries[].sha256",
            });
        }
    }
    let actual = compute_manifest_sha256(&manifest.entries)?;
    if actual != manifest.manifest_sha256 {
        return Err(DeltaError::TargetManifestMismatch {
            expected: manifest.manifest_sha256.clone(),
            actual,
        });
    }
    Ok(())
}

pub fn compute_delta(
    base: &[ArtifactEnvelope],
    target: &[ArtifactEnvelope],
) -> Result<(DefinitionDelta, DeltaStats), DeltaError> {
    let (base_index, base_manifest_sha256) = index_envelopes(base)?;
    let (target_index, target_manifest_sha256) = index_envelopes(target)?;

    let mut entries = Vec::with_capacity(target_index.len());
    let mut kept_entries: usize = 0;
    let mut put_entries: usize = 0;
    let mut put_bytes: usize = 0;

    for (&artifact_id, (envelope, target_sha256)) in &target_index {
        let unchanged = base_index
            .get(artifact_id)
            .is_some_and(|(_, base_sha256)| base_sha256 == target_sha256);
        if unchanged {
            entries.push(DeltaEntry::Keep {
                artifact_id: artifact_id.to_owned(),
                sha256: target_sha256.clone(),
            });
            kept_entries = kept_entries.saturating_add(1);
        } else {
            let (canonical_json, sha256) = envelope_canonical_json_and_sha256(envelope)?;
            let bytes = canonical_json.len();
            if bytes > MAX_DELTA_PUT_BYTES {
                return Err(DeltaError::PutBytesExceeded {
                    artifact_id: artifact_id.to_owned(),
                    bytes,
                    max: MAX_DELTA_PUT_BYTES,
                });
            }
            put_bytes = put_bytes.saturating_add(bytes);
            if put_bytes > MAX_DELTA_TOTAL_PUT_BYTES {
                return Err(DeltaError::TotalPutBytesExceeded {
                    bytes: put_bytes,
                    max: MAX_DELTA_TOTAL_PUT_BYTES,
                });
            }
            entries.push(DeltaEntry::Put {
                artifact_id: artifact_id.to_owned(),
                sha256,
                canonical_json,
            });
            put_entries = put_entries.saturating_add(1);
        }
    }

    let removed_entries = base_index
        .keys()
        .filter(|artifact_id| !target_index.contains_key(*artifact_id))
        .count();

    let stats = DeltaStats {
        total_entries: u64::try_from(entries.len()).unwrap_or(u64::MAX),
        kept_entries: u64::try_from(kept_entries).unwrap_or(u64::MAX),
        put_entries: u64::try_from(put_entries).unwrap_or(u64::MAX),
        removed_entries: u64::try_from(removed_entries).unwrap_or(u64::MAX),
        put_bytes: u64::try_from(put_bytes).unwrap_or(u64::MAX),
    };
    let delta = DefinitionDelta {
        format: DEFINITION_DELTA_FORMAT.to_owned(),
        base_manifest_sha256,
        target_manifest_sha256,
        entries,
    };
    Ok((delta, stats))
}

fn decode_verified_put(
    artifact_id: &str,
    sha256: &str,
    canonical_json: &str,
) -> Result<ArtifactEnvelope, DeltaError> {
    check_artifact_id(artifact_id)?;
    check_json_text_depth(artifact_id, canonical_json)?;
    let Ok(canonical_bytes) = canonicalize_json(canonical_json.as_bytes()) else {
        return Err(DeltaError::NonCanonicalPut {
            artifact_id: artifact_id.to_owned(),
        });
    };
    if canonical_bytes.as_slice() != canonical_json.as_bytes() {
        return Err(DeltaError::NonCanonicalPut {
            artifact_id: artifact_id.to_owned(),
        });
    }
    let actual_sha256 = HashProfile::Norn1.hash_canonical_bytes(canonical_bytes.as_slice());
    if actual_sha256 != sha256 {
        return Err(DeltaError::PutHashMismatch {
            artifact_id: artifact_id.to_owned(),
            expected: sha256.to_owned(),
            actual: actual_sha256,
        });
    }
    let envelope: ArtifactEnvelope =
        serde_json::from_str(canonical_json).map_err(|error| DeltaError::PutEnvelopeDecode {
            artifact_id: artifact_id.to_owned(),
            detail: error.to_string(),
        })?;
    if envelope.artifact_id != artifact_id {
        return Err(DeltaError::PutArtifactIdMismatch {
            expected: artifact_id.to_owned(),
            found: envelope.artifact_id,
        });
    }
    let (reencoded_json, reencoded_sha256) = envelope_canonical_json_and_sha256(&envelope)?;
    if reencoded_sha256 != sha256 {
        return Err(DeltaError::PutHashMismatch {
            artifact_id: artifact_id.to_owned(),
            expected: sha256.to_owned(),
            actual: reencoded_sha256,
        });
    }
    if reencoded_json != canonical_json {
        return Err(DeltaError::NonCanonicalPut {
            artifact_id: artifact_id.to_owned(),
        });
    }
    Ok(envelope)
}

fn apply_entry(
    entry: &DeltaEntry,
    base_index: &EnvelopeIndex<'_>,
    total_put_bytes: &mut usize,
) -> Result<(ManifestEntry, ArtifactEnvelope), DeltaError> {
    match entry {
        DeltaEntry::Keep {
            artifact_id,
            sha256,
        } => {
            check_artifact_id(artifact_id)?;
            if !is_valid_sha256_hex(sha256) {
                return Err(DeltaError::InvalidSha256 {
                    field: "entries[].sha256",
                });
            }
            let Some((base_envelope, base_sha256)) = base_index.get(artifact_id.as_str()) else {
                return Err(DeltaError::MissingBaseArtifact {
                    artifact_id: artifact_id.clone(),
                });
            };
            if base_sha256 != sha256 {
                return Err(DeltaError::BaseHashMismatch {
                    artifact_id: artifact_id.clone(),
                    expected: sha256.clone(),
                    actual: base_sha256.clone(),
                });
            }
            Ok((
                ManifestEntry {
                    artifact_id: artifact_id.clone(),
                    sha256: sha256.clone(),
                },
                (*base_envelope).clone(),
            ))
        }
        DeltaEntry::Put {
            artifact_id,
            sha256,
            canonical_json,
        } => {
            check_artifact_id(artifact_id)?;
            if !is_valid_sha256_hex(sha256) {
                return Err(DeltaError::InvalidSha256 {
                    field: "entries[].sha256",
                });
            }
            let bytes = canonical_json.len();
            if bytes > MAX_DELTA_PUT_BYTES {
                return Err(DeltaError::PutBytesExceeded {
                    artifact_id: artifact_id.clone(),
                    bytes,
                    max: MAX_DELTA_PUT_BYTES,
                });
            }
            *total_put_bytes = total_put_bytes.saturating_add(bytes);
            if *total_put_bytes > MAX_DELTA_TOTAL_PUT_BYTES {
                return Err(DeltaError::TotalPutBytesExceeded {
                    bytes: *total_put_bytes,
                    max: MAX_DELTA_TOTAL_PUT_BYTES,
                });
            }
            let envelope = decode_verified_put(artifact_id, sha256, canonical_json)?;
            Ok((
                ManifestEntry {
                    artifact_id: artifact_id.clone(),
                    sha256: sha256.clone(),
                },
                envelope,
            ))
        }
    }
}

pub fn apply_delta(
    base: &[ArtifactEnvelope],
    delta: &DefinitionDelta,
) -> Result<Vec<ArtifactEnvelope>, DeltaError> {
    if delta.format != DEFINITION_DELTA_FORMAT {
        return Err(DeltaError::InvalidFormat {
            expected: DEFINITION_DELTA_FORMAT,
            found: delta.format.clone(),
        });
    }
    if delta.entries.len() > MAX_DELTA_ENTRIES {
        return Err(DeltaError::EntryLimitExceeded {
            count: delta.entries.len(),
            max: MAX_DELTA_ENTRIES,
        });
    }
    if !is_valid_sha256_hex(&delta.base_manifest_sha256) {
        return Err(DeltaError::InvalidSha256 {
            field: "baseManifestSha256",
        });
    }
    if !is_valid_sha256_hex(&delta.target_manifest_sha256) {
        return Err(DeltaError::InvalidSha256 {
            field: "targetManifestSha256",
        });
    }
    let (base_index, actual_base_sha256) = index_envelopes(base)?;
    if actual_base_sha256 != delta.base_manifest_sha256 {
        return Err(DeltaError::BaseManifestMismatch {
            expected: delta.base_manifest_sha256.clone(),
            actual: actual_base_sha256,
        });
    }

    let mut manifest_entries = Vec::with_capacity(delta.entries.len());
    let mut reconstructed = Vec::with_capacity(delta.entries.len());
    let mut previous: Option<&str> = None;
    let mut total_put_bytes: usize = 0;

    for entry in &delta.entries {
        let artifact_id = match entry {
            DeltaEntry::Keep { artifact_id, .. } | DeltaEntry::Put { artifact_id, .. } => {
                artifact_id.as_str()
            }
        };
        check_entry_order(previous, artifact_id)?;
        previous = Some(artifact_id);
        let (manifest_entry, envelope) = apply_entry(entry, &base_index, &mut total_put_bytes)?;
        manifest_entries.push(manifest_entry);
        reconstructed.push(envelope);
    }

    let actual_target_sha256 = compute_manifest_sha256(&manifest_entries)?;
    if actual_target_sha256 != delta.target_manifest_sha256 {
        return Err(DeltaError::TargetManifestMismatch {
            expected: delta.target_manifest_sha256.clone(),
            actual: actual_target_sha256,
        });
    }
    Ok(reconstructed)
}
