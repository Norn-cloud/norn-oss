use std::collections::BTreeMap;

use norn_ir::canonical::nfc;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use transparency_sha2::{Digest as _, Sha256};

use crate::codec::canonical_json;

use super::follow::Followed;
use super::revision_core::{advance_deletion, retains_deletion};
use super::segment::is_valid_segment_id;
use super::types::{AnalyzerPin, EmbeddingPin, SearchError};

pub const MANIFEST_FORMAT: &str = "norn.search.manifest/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentManifestEntry {
    pub segment_id: String,
    pub object_path: String,
    pub whole_sha256: String,
    pub toc_sha256: String,
    pub header_len: u32,
    pub total_bytes: u64,
    pub doc_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchManifest {
    pub format: String,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_manifest_sha256: Option<String>,
    pub org_id: String,
    pub environment_id: String,
    pub world: String,
    pub frontier_commit_seq: u64,
    pub policy_hash: String,
    pub analyzer: AnalyzerPin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<EmbeddingPin>,
    pub segments: Vec<SegmentManifestEntry>,
    #[serde(with = "tombstones_serde")]
    pub tombstones: BTreeMap<(String, String), u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followed: Option<Followed>,
    #[serde(default, skip_serializing_if = "unbuilt")]
    pub rebuilds: u64,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes the field by reference"
)]
const fn unbuilt(rebuilds: &u64) -> bool {
    *rebuilds == 0
}

impl SearchManifest {
    pub fn to_canonical_bytes(&self) -> Result<Vec<u8>, SearchError> {
        let json = canonical_json(self).map_err(|err| SearchError::Codec(err.to_string()))?;
        Ok(json.into_bytes())
    }

    pub fn sha256(&self) -> Result<String, SearchError> {
        let bytes = self.to_canonical_bytes()?;
        Ok(hex::encode(Sha256::digest(&bytes)))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SearchError> {
        let manifest: Self = crate::codec::from_json_bytes(bytes)
            .map_err(|err| SearchError::Codec(err.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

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

    pub fn check_analyzer(&self) -> Result<(), SearchError> {
        let running = AnalyzerPin::default();
        if self.analyzer == running {
            return Ok(());
        }
        Err(SearchError::PinMismatch(format!(
            "the index was written with analyzer {} {}, this release reads words with {} {}: compact the index to write it again",
            self.analyzer.name, self.analyzer.version, running.name, running.version
        )))
    }

    #[must_use]
    pub fn is_tombstoned(&self, object_type: &str, object_id: &str, version: u64) -> bool {
        self.tombstones
            .get(&composed_key(object_type, object_id))
            .is_some_and(|tomb_version| version <= *tomb_version)
    }

    pub fn record_tombstone(
        &mut self,
        object_type: impl Into<String>,
        object_id: impl Into<String>,
        version: u64,
    ) {
        let key = composed_key(&object_type.into(), &object_id.into());
        let deleted = advance_deletion(self.tombstones.get(&key).copied(), version);
        self.tombstones.insert(key, deleted);
    }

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
        let keeps_a_segment = next.segments.iter().any(|entry| {
            self.segments
                .iter()
                .any(|old| old.object_path == entry.object_path)
        });
        let rebuilt = self.rebuilds.checked_add(1) == Some(next.rebuilds);
        if next.rebuilds != self.rebuilds && (!rebuilt || keeps_a_segment) {
            return Err(SearchError::InvalidManifest(
                "a rebuild counts up by one and keeps no segment".to_owned(),
            ));
        }
        if !rebuilt && next.frontier_commit_seq < self.frontier_commit_seq {
            return Err(SearchError::InvalidManifest(format!(
                "manifest frontier_commit_seq regressed from {} to {}",
                self.frontier_commit_seq, next.frontier_commit_seq
            )));
        }
        for (key, deleted) in &self.tombstones {
            if !rebuilt && !retains_deletion(*deleted, next.tombstones.get(key).copied()) {
                return Err(SearchError::InvalidManifest(
                    "a recorded deletion was dropped or lowered across generations".to_owned(),
                ));
            }
        }
        if next.embedding != self.embedding {
            return Err(SearchError::PinMismatch(
                "embedding pin changed across manifest generations".to_owned(),
            ));
        }
        if next.analyzer != self.analyzer && keeps_a_segment {
            return Err(SearchError::PinMismatch(
                "analyzer pin changed while a segment written with the old one stays".to_owned(),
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

#[must_use]
pub fn composed_key(object_type: &str, object_id: &str) -> (String, String) {
    (nfc(object_type), nfc(object_id))
}

fn recorded_deletions(entries: Vec<TombstoneEntry>) -> BTreeMap<(String, String), u64> {
    let mut map = BTreeMap::new();
    for entry in entries {
        let key = composed_key(&entry.object_type, &entry.object_id);
        let deleted = advance_deletion(map.get(&key).copied(), entry.version);
        map.insert(key, deleted);
    }
    map
}

mod tombstones_serde {
    use super::{
        BTreeMap, Deserializer, Serialize, Serializer, TombstoneEntry, recorded_deletions,
    };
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
        Vec::<TombstoneEntry>::deserialize(deserializer).map(recorded_deletions)
    }
}
