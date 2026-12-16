#![doc = " CAS-advanced manifest and tombstone definitions (`norn.search.manifest/1`)."]

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use transparency_sha2::{Digest as _, Sha256};

use crate::codec::canonical_json;

use super::segment::is_valid_segment_id;
use super::types::{AnalyzerPin, EmbeddingPin, SearchError};

#[doc = " Canonical format tag for [`SearchManifest`]."]
pub const MANIFEST_FORMAT: &str = "norn.search.manifest/1";

#[doc = " Immutable segment reference recorded inside [`SearchManifest`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentManifestEntry {
    #[doc = " Unique immutable segment identifier."]
    pub segment_id: String,
    #[doc = " Object-store path of the encoded segment payload."]
    pub object_path: String,
    #[doc = " Lower-case hexadecimal SHA-256 of the entire segment payload."]
    pub whole_sha256: String,
    #[doc = " Lower-case hexadecimal SHA-256 of the segment header (`NSG2` + len + TOC)."]
    pub toc_sha256: String,
    #[doc = " Byte length of the canonical JSON table of contents inside the header."]
    pub header_len: u32,
    #[doc = " Total byte length of the immutable segment object."]
    pub total_bytes: u64,
    #[doc = " Number of documents stored in this segment."]
    pub doc_count: u32,
}

#[doc = " CAS-advanced manifest pinning active immutable search segments and tombstones."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchManifest {
    #[doc = " Format version tag (`\"norn.search.manifest/1\"`)."]
    pub format: String,
    #[doc = " Strictly monotonic manifest generation (starts at `1`)."]
    pub generation: u64,
    #[doc = " SHA-256 hex digest of the parent manifest (`None` for generation `1`)."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_manifest_sha256: Option<String>,
    #[doc = " Tenant organization identifier."]
    pub org_id: String,
    #[doc = " Deployment environment identifier."]
    pub environment_id: String,
    #[doc = " World or branch identifier."]
    pub world: String,
    #[doc = " Pinned commit sequence frontier reflected by this manifest."]
    pub frontier_commit_seq: u64,
    #[doc = " Hash of the active governance and indexing policy."]
    pub policy_hash: String,
    #[doc = " Pinned lexical analyzer configuration."]
    pub analyzer: AnalyzerPin,
    #[doc = " Optional pinned embedding model configuration."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<EmbeddingPin>,
    #[doc = " Ordered list of active immutable segments."]
    pub segments: Vec<SegmentManifestEntry>,
    #[doc = " Deleted or superseded `(object_type, object_id) -> tombstoned_through_version`."]
    #[serde(default, with = "tombstones_serde")]
    pub tombstones: BTreeMap<(String, String), u64>,
}

impl SearchManifest {
    #[doc = " Encodes this manifest as Norn1 canonical JSON bytes."]
    pub fn to_canonical_bytes(&self) -> Result<Vec<u8>, SearchError> {
        let json = canonical_json(self).map_err(|err| SearchError::Codec(err.to_string()))?;
        Ok(json.into_bytes())
    }

    #[doc = " Computes the lower-case hex SHA-256 digest of this manifest's canonical JSON."]
    pub fn sha256(&self) -> Result<String, SearchError> {
        let bytes = self.to_canonical_bytes()?;
        Ok(hex::encode(Sha256::digest(&bytes)))
    }

    #[doc = " Parses and validates a [`SearchManifest`] from JSON bytes."]
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SearchError> {
        let manifest: Self =
            serde_json::from_slice(bytes).map_err(|err| SearchError::Codec(err.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    #[doc = " Validates structural invariants, format tag, and segment digest syntax."]
    pub fn validate(&self) -> Result<(), SearchError> {
        if self.format != MANIFEST_FORMAT {
            return Err(SearchError::InvalidManifest(format!(
                "unsupported manifest format `{}`",
                self.format
            )));
        }
        if self.generation == 0 {
            return Err(SearchError::InvalidManifest(
                "manifest generation must be >= 1".to_owned(),
            ));
        }
        if self.generation == 1 && self.parent_manifest_sha256.is_some() {
            return Err(SearchError::InvalidManifest(
                "generation 1 manifest must not have parent_manifest_sha256".to_owned(),
            ));
        }
        if self.generation > 1 {
            let Some(parent) = self.parent_manifest_sha256.as_deref() else {
                return Err(SearchError::InvalidManifest(
                    "generation > 1 manifest requires parent_manifest_sha256".to_owned(),
                ));
            };
            validate_sha256_hex(parent, "parent_manifest_sha256")?;
        }
        for entry in &self.segments {
            validate_segment_entry(entry)?;
        }
        Ok(())
    }

    #[doc = " Returns `true` iff `(object_type, object_id)` at `version` is tombstoned."]
    #[must_use]
    pub fn is_tombstoned(&self, object_type: &str, object_id: &str, version: u64) -> bool {
        self.tombstones
            .get(&(object_type.to_owned(), object_id.to_owned()))
            .is_some_and(|tomb_version| version <= *tomb_version)
    }

    #[doc = " Records a tombstone for `(object_type, object_id)` through `version`,"]
    #[doc = " preserving the maximum tombstoned version if one already exists."]
    pub fn record_tombstone(
        &mut self,
        object_type: impl Into<String>,
        object_id: impl Into<String>,
        version: u64,
    ) {
        let key = (object_type.into(), object_id.into());
        let entry = self.tombstones.entry(key).or_insert(0);
        if version > *entry {
            *entry = version;
        }
    }

    #[doc = " Derives the next-generation manifest linked to `self` by `parent_manifest_sha256`."]
    pub fn next_generation(&self, frontier_commit_seq: u64) -> Result<Self, SearchError> {
        let next_gen = self.generation.checked_add(1).ok_or_else(|| {
            SearchError::InvalidManifest("manifest generation overflow".to_owned())
        })?;
        let parent_sha = self.sha256()?;
        let mut next = self.clone();
        next.generation = next_gen;
        next.parent_manifest_sha256 = Some(parent_sha);
        next.frontier_commit_seq = frontier_commit_seq;
        Ok(next)
    }

    #[doc = " Validates that `next` is a legal monotonic successor of `self`."]
    pub fn validate_advance(&self, next: &Self) -> Result<(), SearchError> {
        next.validate()?;
        let expected_gen = self.generation.checked_add(1).ok_or_else(|| {
            SearchError::InvalidManifest("manifest generation overflow".to_owned())
        })?;
        if next.generation != expected_gen {
            return Err(SearchError::ManifestConflict {
                generation: next.generation,
                reason: format!(
                    "expected generation {expected_gen}, got {}",
                    next.generation
                ),
            });
        }
        let expected_parent = self.sha256()?;
        if next.parent_manifest_sha256.as_deref() != Some(expected_parent.as_str()) {
            return Err(SearchError::ManifestConflict {
                generation: next.generation,
                reason: "parent_manifest_sha256 does not match current manifest".to_owned(),
            });
        }
        if next.org_id != self.org_id
            || next.environment_id != self.environment_id
            || next.world != self.world
        {
            return Err(SearchError::InvalidManifest(
                "manifest tenant or world scope changed across generations".to_owned(),
            ));
        }
        if next.frontier_commit_seq < self.frontier_commit_seq {
            return Err(SearchError::InvalidManifest(format!(
                "manifest frontier_commit_seq regressed from {} to {}",
                self.frontier_commit_seq, next.frontier_commit_seq
            )));
        }
        if next.analyzer != self.analyzer || next.embedding != self.embedding {
            return Err(SearchError::PinMismatch(
                "analyzer or embedding pin changed across manifest generations".to_owned(),
            ));
        }
        Ok(())
    }
}

pub(super) fn validate_relative_path(path: &str) -> Result<(), SearchError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.chars().any(|ch| ch == '\\' || ch.is_control())
    {
        return Err(SearchError::InvalidManifest(format!(
            "invalid relative object path `{path}`"
        )));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(SearchError::InvalidManifest(format!(
                "path traversal or empty component in object path `{path}`"
            )));
        }
    }
    Ok(())
}

pub(super) fn is_reserved_manifest_path(path: &str) -> bool {
    path == "manifest.json" || path.ends_with("/manifest.json")
}

fn validate_segment_entry(entry: &SegmentManifestEntry) -> Result<(), SearchError> {
    if !is_valid_segment_id(&entry.segment_id) {
        return Err(SearchError::InvalidManifest(format!(
            "invalid segment_id `{}`",
            entry.segment_id
        )));
    }
    validate_relative_path(&entry.object_path)?;
    if is_reserved_manifest_path(&entry.object_path) {
        return Err(SearchError::InvalidManifest(format!(
            "segment object_path `{}` collides with reserved manifest path",
            entry.object_path
        )));
    }
    validate_sha256_hex(&entry.whole_sha256, "whole_sha256")?;
    validate_sha256_hex(&entry.toc_sha256, "toc_sha256")?;
    let min_bytes = 8_u64.saturating_add(u64::from(entry.header_len));
    if entry.total_bytes < min_bytes {
        return Err(SearchError::InvalidManifest(format!(
            "segment `{}` total_bytes ({}) smaller than header ({min_bytes})",
            entry.segment_id, entry.total_bytes
        )));
    }
    Ok(())
}

fn validate_sha256_hex(digest: &str, field: &str) -> Result<(), SearchError> {
    let valid = digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid {
        return Err(SearchError::InvalidManifest(format!(
            "invalid SHA-256 hex digest in `{field}`"
        )));
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
struct TombstoneEntry {
    object_type: String,
    object_id: String,
    version: u64,
}

mod tombstones_serde {
    use super::{BTreeMap, Deserializer, Serialize, Serializer, TombstoneEntry};
    use serde::Deserialize;

    pub(super) fn serialize<S>(
        map: &BTreeMap<(String, String), u64>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let entries: Vec<TombstoneEntry> = map
            .iter()
            .map(|((object_type, object_id), version)| TombstoneEntry {
                object_type: object_type.clone(),
                object_id: object_id.clone(),
                version: *version,
            })
            .collect();
        entries.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<BTreeMap<(String, String), u64>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let entries = Vec::<TombstoneEntry>::deserialize(deserializer)?;
        let mut map = BTreeMap::new();
        for entry in entries {
            let slot = map.entry((entry.object_type, entry.object_id)).or_insert(0);
            if entry.version > *slot {
                *slot = entry.version;
            }
        }
        Ok(map)
    }
}
