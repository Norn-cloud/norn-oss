use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

use crate::codec::canonical_json;
use crate::error::CellError;

pub use super::sha256_hex;

pub const LAKE_MANIFEST_FORMAT_V1: &str = "norn.lake.manifest/1";
pub const LAKE_MANIFEST_FORMAT_V2: &str = "norn.lake.manifest/2";
pub const LAKE_MANIFEST_FORMAT: &str = LAKE_MANIFEST_FORMAT_V2;
pub const MANIFEST_FILENAME: &str = "manifest.json";

pub const MIN_BLOCK_SIZE: u32 = 4_096;
pub const MAX_BLOCK_SIZE: u32 = 16_777_216;

pub const BLOCK_SIDECAR_MAGIC: [u8; 4] = *b"NBLK";
pub const BLOCK_SIDECAR_VERSION: u32 = 1;
pub const BLOCK_SIDECAR_HEADER_BYTES: usize = 24;
pub const MAX_SIDECAR_BYTES: u64 = 67_108_864;
const SHA256_BYTES: usize = 32;
const MAX_DECIMAL_SCALE: u8 = 38;
const MAX_DECIMAL_UNSCALED_ABS: u128 = 99_999_999_999_999_999_999_999_999_999_999_999_999;

#[derive(Debug, thiserror::Error)]
pub enum LakeStoreError {
    #[error("unsupported lake manifest format `{found}` (expected `{expected}`)")]
    UnsupportedFormat {
        found: String,
        expected: &'static str,
    },
    #[error("invalid lake manifest: {0}")]
    InvalidManifest(String),
    #[error("invalid block index: {0}")]
    InvalidBlockIndex(String),
    #[error("invalid byte range [{start}, {end}) for total_bytes {total_bytes}")]
    InvalidRange {
        start: u64,
        end: u64,
        total_bytes: u64,
    },
    #[error("digest mismatch for {context}: expected `{expected}`, found `{actual}`")]
    DigestMismatch {
        context: String,
        expected: String,
        actual: String,
    },
    #[error("manifest CAS conflict: {0}")]
    ManifestConflict(String),
    #[error("invalid object path `{path}`: {reason}")]
    InvalidPath { path: String, reason: &'static str },
    #[error("canonical serialization: {0}")]
    Canonical(#[from] CellError),
    #[error("manifest json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("object storage: {0}")]
    Storage(String),
}

#[derive(Debug, Clone, Default)]
pub struct StreamingSha256 {
    hasher: Sha256,
}

impl StreamingSha256 {
    #[must_use]
    pub fn new() -> Self {
        Self {
            hasher: Sha256::new(),
        }
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
    }

    #[must_use]
    pub fn finish_bytes(self) -> [u8; 32] {
        self.hasher.finalize().into()
    }

    #[must_use]
    pub fn finish_hex(self) -> String {
        hex::encode(self.finish_bytes())
    }
}

#[must_use]
pub fn is_valid_sha256_hex(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn validate_sha256_hex(digest: &str, context: &str) -> Result<(), LakeStoreError> {
    if is_valid_sha256_hex(digest) {
        return Ok(());
    }
    Err(LakeStoreError::InvalidManifest(format!(
        "{context}: expected 64 lowercase hex characters"
    )))
}

pub fn validate_relative_path(path: &str) -> Result<(), LakeStoreError> {
    let invalid = |reason: &'static str| LakeStoreError::InvalidPath {
        path: path.to_owned(),
        reason,
    };
    if path.is_empty() {
        return Err(invalid("path must not be empty"));
    }
    if path.starts_with('/') || path.ends_with('/') {
        return Err(invalid("path must not have leading or trailing '/'"));
    }
    if path
        .bytes()
        .any(|b| !b.is_ascii() || b == b'\\' || b.is_ascii_control())
    {
        return Err(invalid(
            "path must contain only ASCII characters without backslashes or control characters",
        ));
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(invalid("path must not contain empty segments"));
        }
        if segment == "." || segment == ".." {
            return Err(invalid(
                "path must not contain '.' or '..' traversal segments",
            ));
        }
    }
    Ok(())
}

fn validate_non_manifest_path(path: &str) -> Result<(), LakeStoreError> {
    validate_relative_path(path)?;
    if path
        .split('/')
        .any(|part| part.eq_ignore_ascii_case(MANIFEST_FILENAME))
    {
        return Err(LakeStoreError::InvalidPath {
            path: path.to_owned(),
            reason: "must not use reserved manifest path",
        });
    }
    Ok(())
}

fn validate_ascii_token(value: &str, label: &str) -> Result<(), LakeStoreError> {
    if value.is_empty()
        || value != value.trim()
        || value.bytes().any(|b| !b.is_ascii() || b.is_ascii_control())
    {
        return Err(LakeStoreError::InvalidManifest(format!(
            "{label} must be non-empty trimmed printable ASCII"
        )));
    }
    Ok(())
}

pub fn validate_block_size(block_size: u32) -> Result<(), LakeStoreError> {
    if !(MIN_BLOCK_SIZE..=MAX_BLOCK_SIZE).contains(&block_size) || !block_size.is_power_of_two() {
        return Err(LakeStoreError::InvalidBlockIndex(format!(
            "block_size {block_size} must be a power of two in [{MIN_BLOCK_SIZE}, {MAX_BLOCK_SIZE}]"
        )));
    }
    Ok(())
}

fn expected_block_count(total_bytes: u64, block_size: u32) -> Result<u64, LakeStoreError> {
    validate_block_size(block_size)?;
    if total_bytes == 0 {
        return Ok(0);
    }
    let bs = u64::from(block_size);
    let last_offset = total_bytes
        .checked_sub(1)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("total_bytes underflow".to_owned()))?;
    let quot = last_offset.checked_div(bs).ok_or_else(|| {
        LakeStoreError::InvalidBlockIndex("block_size division failed".to_owned())
    })?;
    quot.checked_add(1)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("block count overflow".to_owned()))
}

fn compute_block_range(block_size: u32, total_bytes: u64, block_index: u64) -> Option<(u64, u64)> {
    if validate_block_size(block_size).is_err() || total_bytes == 0 {
        return None;
    }
    let bs = u64::from(block_size);
    let start = block_index.checked_mul(bs)?;
    if start >= total_bytes {
        return None;
    }
    let end = start.saturating_add(bs).min(total_bytes);
    Some((start, end))
}

fn compute_covering_blocks(
    block_size: u32,
    total_bytes: u64,
    start: u64,
    end: u64,
) -> Result<(u64, u64), LakeStoreError> {
    validate_block_size(block_size)?;
    if start >= end || end > total_bytes {
        return Err(LakeStoreError::InvalidRange {
            start,
            end,
            total_bytes,
        });
    }
    let bs = u64::from(block_size);
    let first_block = start.checked_div(bs).ok_or_else(|| {
        LakeStoreError::InvalidBlockIndex("block_size division failed".to_owned())
    })?;
    let last_byte = end
        .checked_sub(1)
        .ok_or_else(|| LakeStoreError::InvalidRange {
            start,
            end,
            total_bytes,
        })?;
    let last_block = last_byte.checked_div(bs).ok_or_else(|| {
        LakeStoreError::InvalidBlockIndex("block_size division failed".to_owned())
    })?;
    Ok((first_block, last_block))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotPin {
    pub org_id: String,
    pub environment_id: String,
    pub world: String,
    pub frontier_commit_seq: u64,
    pub definitions_version: u64,
    pub model_hash: String,
    pub policy_hash: String,
}

impl SnapshotPin {
    pub fn validate(&self) -> Result<(), LakeStoreError> {
        let fields = [
            ("org_id", self.org_id.as_str()),
            ("environment_id", self.environment_id.as_str()),
            ("world", self.world.as_str()),
            ("model_hash", self.model_hash.as_str()),
            ("policy_hash", self.policy_hash.as_str()),
        ];
        for (name, value) in fields {
            if value.trim().is_empty() {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "snapshot.{name} must not be empty"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    Parquet,
    Vortex,
    SearchSegment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentTier {
    Active,
    ColdFinalized,
    Rollup,
    Overlay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SegmentProvenance {
    CommandCertified {},
    ObservedWithFindings {
        #[serde(rename = "openFindings")]
        open_findings: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum BoundScalar {
    Int(i64),
    Uint(u64),
    Decimal { unscaled: String, scale: u8 },
    Text(String),
    TimestampMs(i64),
    DateDay(i32),
    Bool(bool),
}

impl BoundScalar {
    pub fn validate(&self, column: &str) -> Result<(), LakeStoreError> {
        match self {
            Self::Int(_)
            | Self::Uint(_)
            | Self::Text(_)
            | Self::TimestampMs(_)
            | Self::DateDay(_)
            | Self::Bool(_) => Ok(()),
            Self::Decimal { unscaled, scale } => {
                if *scale > MAX_DECIMAL_SCALE {
                    return Err(LakeStoreError::InvalidManifest(format!(
                        "bounds.{column} decimal scale {scale} exceeds {MAX_DECIMAL_SCALE}"
                    )));
                }
                let parsed: i128 = unscaled.parse().map_err(|_err| {
                    LakeStoreError::InvalidManifest(format!(
                        "bounds.{column} decimal unscaled `{unscaled}` is not a valid i128"
                    ))
                })?;
                if parsed.unsigned_abs() > MAX_DECIMAL_UNSCALED_ABS {
                    return Err(LakeStoreError::InvalidManifest(format!(
                        "bounds.{column} decimal unscaled `{unscaled}` exceeds 38 digits"
                    )));
                }
                if parsed.to_string() != *unscaled {
                    return Err(LakeStoreError::InvalidManifest(format!(
                        "bounds.{column} decimal unscaled `{unscaled}` is not canonical"
                    )));
                }
                Ok(())
            }
        }
    }

    pub fn try_cmp(&self, other: &Self, column: &str) -> Result<Ordering, LakeStoreError> {
        let mismatch = || {
            LakeStoreError::InvalidManifest(format!(
                "bounds.{column} min and max have incompatible scalar types"
            ))
        };
        match self {
            Self::Int(lhs) => {
                if let Self::Int(rhs) = other {
                    Ok(lhs.cmp(rhs))
                } else {
                    Err(mismatch())
                }
            }
            Self::Uint(lhs) => {
                if let Self::Uint(rhs) = other {
                    Ok(lhs.cmp(rhs))
                } else {
                    Err(mismatch())
                }
            }
            Self::Decimal {
                unscaled: lhs,
                scale: lhs_scale,
            } => {
                if let Self::Decimal {
                    unscaled: rhs,
                    scale: rhs_scale,
                } = other
                {
                    if lhs_scale != rhs_scale {
                        return Err(LakeStoreError::InvalidManifest(format!(
                            "bounds.{column} decimal scales {lhs_scale} and {rhs_scale} disagree"
                        )));
                    }
                    let lhs_val: i128 = lhs.parse().map_err(|_err| mismatch())?;
                    let rhs_val: i128 = rhs.parse().map_err(|_err| mismatch())?;
                    Ok(lhs_val.cmp(&rhs_val))
                } else {
                    Err(mismatch())
                }
            }
            Self::Text(lhs) => {
                if let Self::Text(rhs) = other {
                    Ok(lhs.cmp(rhs))
                } else {
                    Err(mismatch())
                }
            }
            Self::TimestampMs(lhs) => {
                if let Self::TimestampMs(rhs) = other {
                    Ok(lhs.cmp(rhs))
                } else {
                    Err(mismatch())
                }
            }
            Self::DateDay(lhs) => {
                if let Self::DateDay(rhs) = other {
                    Ok(lhs.cmp(rhs))
                } else {
                    Err(mismatch())
                }
            }
            Self::Bool(lhs) => {
                if let Self::Bool(rhs) = other {
                    Ok(lhs.cmp(rhs))
                } else {
                    Err(mismatch())
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColumnRange {
    pub min: BoundScalar,
    pub max: BoundScalar,
}

impl ColumnRange {
    pub fn validate(&self, column: &str) -> Result<(), LakeStoreError> {
        self.min.validate(column)?;
        self.max.validate(column)?;
        if self.min.try_cmp(&self.max, column)? == Ordering::Greater {
            return Err(LakeStoreError::InvalidManifest(format!(
                "bounds.{column} min exceeds max"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColumnBounds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<ColumnRange>,
    pub null_count: u64,
}

impl ColumnBounds {
    pub fn validate(&self, column: &str, row_count: u64) -> Result<(), LakeStoreError> {
        if self.null_count > row_count {
            return Err(LakeStoreError::InvalidManifest(format!(
                "bounds.{column} null_count {} exceeds row_count {row_count}",
                self.null_count
            )));
        }
        if let Some(range) = &self.range {
            if self.null_count == row_count {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "bounds.{column} specifies range when all {row_count} rows are null"
                )));
            }
            range.validate(column)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundsPredicate {
    Eq(BoundScalar),
    Lt(BoundScalar),
    Le(BoundScalar),
    Gt(BoundScalar),
    Ge(BoundScalar),
    IsNull,
    IsNotNull,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBounds {
    segment_sha256: String,
    schema_digest: [u8; 32],
    row_count: u64,
    columns: BTreeMap<String, ColumnBounds>,
}

impl VerifiedBounds {
    pub fn compute_from_columns(
        segment_sha256: &str,
        schema_digest: [u8; 32],
        row_count: u64,
        columns: &BTreeMap<String, Vec<Option<BoundScalar>>>,
    ) -> Result<Self, LakeStoreError> {
        if !is_valid_sha256_hex(segment_sha256) {
            return Err(LakeStoreError::InvalidManifest(format!(
                "verified_bounds.segment_sha256 `{segment_sha256}` is not valid lowercase sha256 hex"
            )));
        }
        let mut verified = BTreeMap::new();
        for (column, values) in columns {
            validate_ascii_token(column, "verified_bounds.column")?;
            let actual_rows = u64::try_from(values.len()).map_err(|_err| {
                LakeStoreError::InvalidManifest(format!("bounds.{column} row count overflows u64"))
            })?;
            if actual_rows != row_count {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "bounds.{column} has {actual_rows} rows, expected {row_count}"
                )));
            }
            let bounds = compute_column_bounds(column, values)?;
            bounds.validate(column, row_count)?;
            verified.insert(column.clone(), bounds);
        }
        Ok(Self {
            segment_sha256: segment_sha256.to_owned(),
            schema_digest,
            row_count,
            columns: verified,
        })
    }

    pub fn verify_against_columns(
        segment_sha256: &str,
        schema_digest: [u8; 32],
        declared: &BTreeMap<String, ColumnBounds>,
        row_count: u64,
        actual_columns: &BTreeMap<String, Vec<Option<BoundScalar>>>,
    ) -> Result<Self, LakeStoreError> {
        let actual = Self::compute_from_columns(
            segment_sha256,
            schema_digest,
            row_count,
            actual_columns,
        )?;
        for (column, decl) in declared {
            decl.validate(column, row_count)?;
            let observed = actual.columns.get(column).ok_or_else(|| {
                LakeStoreError::InvalidManifest(format!(
                    "bounds.{column} declared in manifest is missing from segment data"
                ))
            })?;
            verify_declared_encloses(column, decl, observed)?;
        }
        Ok(actual)
    }

    #[must_use]
    pub fn segment_sha256(&self) -> &str {
        &self.segment_sha256
    }

    #[must_use]
    pub const fn schema_digest(&self) -> [u8; 32] {
        self.schema_digest
    }

    #[must_use]
    pub const fn row_count(&self) -> u64 {
        self.row_count
    }

    #[must_use]
    pub fn column(&self, name: &str) -> Option<&ColumnBounds> {
        self.columns.get(name)
    }

    pub fn may_satisfy_for_segment(
        &self,
        expected_segment_sha256: &str,
        expected_schema_digest: [u8; 32],
        column: &str,
        predicate: &BoundsPredicate,
    ) -> Result<bool, LakeStoreError> {
        if self.segment_sha256 != expected_segment_sha256 {
            return Err(LakeStoreError::DigestMismatch {
                context: "verified_bounds.segment_sha256".to_owned(),
                expected: expected_segment_sha256.to_owned(),
                actual: self.segment_sha256.clone(),
            });
        }
        if self.schema_digest != expected_schema_digest {
            return Err(LakeStoreError::DigestMismatch {
                context: "verified_bounds.schema_digest".to_owned(),
                expected: hex::encode(expected_schema_digest),
                actual: hex::encode(self.schema_digest),
            });
        }
        self.may_satisfy(column, predicate)
    }

    pub fn may_satisfy(
        &self,
        column: &str,
        predicate: &BoundsPredicate,
    ) -> Result<bool, LakeStoreError> {
        let Some(bounds) = self.columns.get(column) else {
            return Ok(true);
        };
        match predicate {
            BoundsPredicate::IsNull => Ok(bounds.null_count > 0),
            BoundsPredicate::IsNotNull => Ok(bounds.null_count < self.row_count),
            BoundsPredicate::Eq(value) => {
                value.validate(column)?;
                let Some(range) = &bounds.range else {
                    return Ok(false);
                };
                Ok(range.min.try_cmp(value, column)? != Ordering::Greater
                    && range.max.try_cmp(value, column)? != Ordering::Less)
            }
            BoundsPredicate::Lt(value) => {
                value.validate(column)?;
                let Some(range) = &bounds.range else {
                    return Ok(false);
                };
                Ok(range.min.try_cmp(value, column)? == Ordering::Less)
            }
            BoundsPredicate::Le(value) => {
                value.validate(column)?;
                let Some(range) = &bounds.range else {
                    return Ok(false);
                };
                Ok(range.min.try_cmp(value, column)? != Ordering::Greater)
            }
            BoundsPredicate::Gt(value) => {
                value.validate(column)?;
                let Some(range) = &bounds.range else {
                    return Ok(false);
                };
                Ok(range.max.try_cmp(value, column)? == Ordering::Greater)
            }
            BoundsPredicate::Ge(value) => {
                value.validate(column)?;
                let Some(range) = &bounds.range else {
                    return Ok(false);
                };
                Ok(range.max.try_cmp(value, column)? != Ordering::Less)
            }
        }
    }
}

fn compute_column_bounds(
    column: &str,
    values: &[Option<BoundScalar>],
) -> Result<ColumnBounds, LakeStoreError> {
    let mut null_count = 0_u64;
    let mut min: Option<BoundScalar> = None;
    let mut max: Option<BoundScalar> = None;
    for entry in values {
        let Some(scalar) = entry else {
            null_count = null_count.saturating_add(1);
            continue;
        };
        scalar.validate(column)?;
        if let (Some(lo), Some(hi)) = (&mut min, &mut max) {
            if scalar.try_cmp(lo, column)? == Ordering::Less {
                lo.clone_from(scalar);
            }
            if scalar.try_cmp(hi, column)? == Ordering::Greater {
                hi.clone_from(scalar);
            }
        } else {
            min = Some(scalar.clone());
            max = Some(scalar.clone());
        }
    }
    let range = match (min, max) {
        (Some(lo), Some(hi)) => Some(ColumnRange { min: lo, max: hi }),
        _ => None,
    };
    Ok(ColumnBounds { range, null_count })
}

fn verify_declared_encloses(
    column: &str,
    declared: &ColumnBounds,
    observed: &ColumnBounds,
) -> Result<(), LakeStoreError> {
    if declared.null_count != observed.null_count {
        return Err(LakeStoreError::InvalidManifest(format!(
            "bounds.{column} declared null_count {} disagrees with observed {}",
            declared.null_count, observed.null_count
        )));
    }
    match (&declared.range, &observed.range) {
        (None, None) => Ok(()),
        (Some(decl), Some(obs)) => {
            if decl.min.try_cmp(&obs.min, column)? == Ordering::Greater {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "bounds.{column} declared min excludes observed minimum"
                )));
            }
            if decl.max.try_cmp(&obs.max, column)? == Ordering::Less {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "bounds.{column} declared max excludes observed maximum"
                )));
            }
            Ok(())
        }
        (Some(_), None) | (None, Some(_)) => Err(LakeStoreError::InvalidManifest(format!(
            "bounds.{column} declared range presence disagrees with observed data"
        ))),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SegmentLayout {
    pub object_type: String,
    pub compartment: String,
    pub tier: SegmentTier,
    pub layout_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_bucket: Option<String>,
    pub provenance: SegmentProvenance,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bounds: BTreeMap<String, ColumnBounds>,
}

impl SegmentLayout {
    pub fn validate(&self, row_count: u64) -> Result<(), LakeStoreError> {
        validate_ascii_token(&self.object_type, "layout.object_type")?;
        validate_ascii_token(&self.compartment, "layout.compartment")?;
        if self.layout_version == 0 {
            return Err(LakeStoreError::InvalidManifest(
                "layout.layout_version must be >= 1".to_owned(),
            ));
        }
        let mut seen_sort_keys = BTreeSet::new();
        for key in &self.sort_keys {
            validate_ascii_token(key, "layout.sort_keys")?;
            if !seen_sort_keys.insert(key.as_str()) {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "layout.sort_keys contains duplicate column `{key}`"
                )));
            }
        }
        if let Some(bucket) = &self.time_bucket {
            validate_ascii_token(bucket, "layout.time_bucket")?;
        }
        for (column, bounds) in &self.bounds {
            validate_ascii_token(column, "layout.bounds key")?;
            bounds.validate(column, row_count)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BlockDigestIndex {
    pub block_size: u32,
    pub total_bytes: u64,
    pub whole_sha256: String,
    pub block_sha256s: Vec<String>,
}

impl BlockDigestIndex {
    pub fn from_bytes(bytes: &[u8], block_size: u32) -> Result<Self, LakeStoreError> {
        validate_block_size(block_size)?;
        let total_bytes = u64::try_from(bytes.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("segment length overflows u64".to_owned())
        })?;
        let chunk_size = usize::try_from(block_size).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("block_size overflows usize".to_owned())
        })?;
        let whole_sha256 = sha256_hex(bytes);
        let block_sha256s = bytes.chunks(chunk_size).map(sha256_hex).collect();
        Ok(Self {
            block_size,
            total_bytes,
            whole_sha256,
            block_sha256s,
        })
    }

    pub fn validate(&self) -> Result<(), LakeStoreError> {
        let expected_blocks = expected_block_count(self.total_bytes, self.block_size)?;
        if !is_valid_sha256_hex(&self.whole_sha256) {
            return Err(LakeStoreError::InvalidBlockIndex(
                "whole_sha256 must be 64 lowercase hex characters".to_owned(),
            ));
        }
        let actual_blocks = u64::try_from(self.block_sha256s.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("block digest count overflows u64".to_owned())
        })?;
        if actual_blocks != expected_blocks {
            return Err(LakeStoreError::InvalidBlockIndex(format!(
                "expected {expected_blocks} block digests for {} bytes at block_size {}, found {actual_blocks}",
                self.total_bytes, self.block_size
            )));
        }
        if self.total_bytes == 0 && self.whole_sha256 != sha256_hex(b"") {
            return Err(LakeStoreError::InvalidBlockIndex(
                "empty segment whole_sha256 does not match empty payload digest".to_owned(),
            ));
        }
        if self.block_sha256s.len() == 1 && self.block_sha256s.first() != Some(&self.whole_sha256) {
            return Err(LakeStoreError::InvalidBlockIndex(
                "single-block segment whole_sha256 disagrees with block 0 digest".to_owned(),
            ));
        }
        for (idx, digest) in self.block_sha256s.iter().enumerate() {
            if !is_valid_sha256_hex(digest) {
                return Err(LakeStoreError::InvalidBlockIndex(format!(
                    "block_sha256s[{idx}] must be 64 lowercase hex characters"
                )));
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn block_range(&self, block_index: u64) -> Option<(u64, u64)> {
        compute_block_range(self.block_size, self.total_bytes, block_index)
    }

    pub fn verify_block(&self, block_index: u64, bytes: &[u8]) -> Result<(), LakeStoreError> {
        let (start, end) = self.block_range(block_index).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex(format!(
                "block index {block_index} out of bounds for {} bytes",
                self.total_bytes
            ))
        })?;
        let idx = usize::try_from(block_index).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex(format!("block index {block_index} overflows usize"))
        })?;
        let expected = self.block_sha256s.get(idx).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex(format!(
                "missing digest entry for block {block_index}"
            ))
        })?;
        verify_block_digest(block_index, start, end, expected, bytes)
    }

    pub fn covering_blocks(&self, start: u64, end: u64) -> Result<(u64, u64), LakeStoreError> {
        compute_covering_blocks(self.block_size, self.total_bytes, start, end)
    }
}

fn verify_block_digest(
    block_index: u64,
    start: u64,
    end: u64,
    expected_hex: &str,
    bytes: &[u8],
) -> Result<(), LakeStoreError> {
    let expected_len = end
        .checked_sub(start)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("block range underflow".to_owned()))?;
    let actual_len = u64::try_from(bytes.len()).map_err(|_err| {
        LakeStoreError::InvalidBlockIndex("block length overflows u64".to_owned())
    })?;
    let actual = sha256_hex(bytes);
    if actual_len != expected_len || actual != expected_hex {
        return Err(LakeStoreError::DigestMismatch {
            context: format!(
                "block {block_index} (expected {expected_len} bytes, got {actual_len} bytes)"
            ),
            expected: expected_hex.to_owned(),
            actual,
        });
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BlockDigestSidecar {
    pub sidecar_path: String,
    pub index_sha256: String,
    pub block_size: u32,
    pub total_bytes: u64,
    pub whole_sha256: String,
    pub block_count: u64,
}

impl BlockDigestSidecar {
    pub fn validate(&self) -> Result<(), LakeStoreError> {
        validate_non_manifest_path(&self.sidecar_path)?;
        if !is_valid_sha256_hex(&self.index_sha256) {
            return Err(LakeStoreError::InvalidBlockIndex(
                "index_sha256 must be 64 lowercase hex characters".to_owned(),
            ));
        }
        if !is_valid_sha256_hex(&self.whole_sha256) {
            return Err(LakeStoreError::InvalidBlockIndex(
                "whole_sha256 must be 64 lowercase hex characters".to_owned(),
            ));
        }
        let expected_blocks = expected_block_count(self.total_bytes, self.block_size)?;
        if self.block_count != expected_blocks {
            return Err(LakeStoreError::InvalidBlockIndex(format!(
                "expected {expected_blocks} block digests for {} bytes at block_size {}, found {}",
                self.total_bytes, self.block_size, self.block_count
            )));
        }
        if self.total_bytes == 0 && self.whole_sha256 != sha256_hex(b"") {
            return Err(LakeStoreError::InvalidBlockIndex(
                "empty segment whole_sha256 does not match empty payload digest".to_owned(),
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn block_range(&self, block_index: u64) -> Option<(u64, u64)> {
        compute_block_range(self.block_size, self.total_bytes, block_index)
    }

    pub fn covering_blocks(&self, start: u64, end: u64) -> Result<(u64, u64), LakeStoreError> {
        compute_covering_blocks(self.block_size, self.total_bytes, start, end)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BlockDigestSource {
    Inline(BlockDigestIndex),
    Sidecar(BlockDigestSidecar),
}

impl BlockDigestSource {
    pub fn validate(&self) -> Result<(), LakeStoreError> {
        match self {
            Self::Inline(inline) => inline.validate(),
            Self::Sidecar(sidecar) => sidecar.validate(),
        }
    }

    #[must_use]
    pub const fn block_size(&self) -> u32 {
        match self {
            Self::Inline(inline) => inline.block_size,
            Self::Sidecar(sidecar) => sidecar.block_size,
        }
    }

    #[must_use]
    pub const fn total_bytes(&self) -> u64 {
        match self {
            Self::Inline(inline) => inline.total_bytes,
            Self::Sidecar(sidecar) => sidecar.total_bytes,
        }
    }

    #[must_use]
    pub fn whole_sha256(&self) -> &str {
        match self {
            Self::Inline(inline) => &inline.whole_sha256,
            Self::Sidecar(sidecar) => &sidecar.whole_sha256,
        }
    }

    #[must_use]
    pub fn block_count(&self) -> u64 {
        match self {
            Self::Inline(inline) => u64::try_from(inline.block_sha256s.len()).unwrap_or(u64::MAX),
            Self::Sidecar(sidecar) => sidecar.block_count,
        }
    }

    #[must_use]
    pub fn block_range(&self, block_index: u64) -> Option<(u64, u64)> {
        match self {
            Self::Inline(inline) => inline.block_range(block_index),
            Self::Sidecar(sidecar) => sidecar.block_range(block_index),
        }
    }

    pub fn covering_blocks(&self, start: u64, end: u64) -> Result<(u64, u64), LakeStoreError> {
        match self {
            Self::Inline(inline) => inline.covering_blocks(start, end),
            Self::Sidecar(sidecar) => sidecar.covering_blocks(start, end),
        }
    }

    #[must_use]
    pub const fn sidecar(&self) -> Option<&BlockDigestSidecar> {
        match self {
            Self::Inline(_) => None,
            Self::Sidecar(sidecar) => Some(sidecar),
        }
    }
}

#[derive(Debug, Clone)]
pub struct VerifiedBlockSidecar {
    sidecar: BlockDigestSidecar,
    bytes: Arc<[u8]>,
}

impl VerifiedBlockSidecar {
    pub fn expected_byte_len(sidecar: &BlockDigestSidecar) -> Result<u64, LakeStoreError> {
        sidecar.validate()?;
        let body_bytes = sidecar
            .block_count
            .checked_mul(u64::try_from(SHA256_BYTES).unwrap_or(32))
            .ok_or_else(|| {
                LakeStoreError::InvalidBlockIndex("sidecar body byte length overflow".to_owned())
            })?;
        let header_bytes = u64::try_from(BLOCK_SIDECAR_HEADER_BYTES).unwrap_or(24);
        let total = header_bytes.checked_add(body_bytes).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex("sidecar total byte length overflow".to_owned())
        })?;
        if total > MAX_SIDECAR_BYTES {
            return Err(LakeStoreError::InvalidBlockIndex(format!(
                "sidecar length {total} exceeds maximum {MAX_SIDECAR_BYTES} bytes"
            )));
        }
        Ok(total)
    }

    pub fn verify(bytes: Arc<[u8]>, sidecar: &BlockDigestSidecar) -> Result<Self, LakeStoreError> {
        let expected_len = Self::expected_byte_len(sidecar)?;
        let actual_len = u64::try_from(bytes.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("sidecar length overflows u64".to_owned())
        })?;
        if actual_len > MAX_SIDECAR_BYTES {
            return Err(LakeStoreError::InvalidBlockIndex(format!(
                "sidecar length {actual_len} exceeds maximum {MAX_SIDECAR_BYTES} bytes"
            )));
        }
        let actual_index_sha = sha256_hex(&bytes);
        if actual_index_sha != sidecar.index_sha256 {
            return Err(LakeStoreError::DigestMismatch {
                context: format!("block digest sidecar `{}`", sidecar.sidecar_path),
                expected: sidecar.index_sha256.clone(),
                actual: actual_index_sha,
            });
        }
        validate_sidecar_structure(&bytes, sidecar, expected_len)?;
        Ok(Self {
            sidecar: sidecar.clone(),
            bytes,
        })
    }

    #[must_use]
    pub const fn descriptor(&self) -> &BlockDigestSidecar {
        &self.sidecar
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    #[must_use]
    pub fn block_range(&self, block_index: u64) -> Option<(u64, u64)> {
        self.sidecar.block_range(block_index)
    }

    pub fn block_digest_bytes(&self, block_index: u64) -> Result<[u8; 32], LakeStoreError> {
        raw_sidecar_block_digest_bytes(&self.bytes, block_index)
    }

    pub fn block_digest_hex(&self, block_index: u64) -> Result<String, LakeStoreError> {
        Ok(hex::encode(self.block_digest_bytes(block_index)?))
    }

    pub fn verify_block(&self, block_index: u64, block_bytes: &[u8]) -> Result<(), LakeStoreError> {
        let (start, end) = self.sidecar.block_range(block_index).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex(format!(
                "block index {block_index} out of bounds for {} bytes",
                self.sidecar.total_bytes
            ))
        })?;
        let expected_hex = self.block_digest_hex(block_index)?;
        verify_block_digest(block_index, start, end, &expected_hex, block_bytes)
    }
}

pub struct BinaryBlockDigests;

impl BinaryBlockDigests {
    pub fn encode(
        block_size: u32,
        total_bytes: u64,
        digests: &[[u8; 32]],
    ) -> Result<Vec<u8>, LakeStoreError> {
        let expected_blocks = expected_block_count(total_bytes, block_size)?;
        let actual_blocks = u64::try_from(digests.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("block digest count overflows u64".to_owned())
        })?;
        if actual_blocks != expected_blocks {
            return Err(LakeStoreError::InvalidBlockIndex(format!(
                "expected {expected_blocks} block digests for {total_bytes} bytes at block_size {block_size}, found {actual_blocks}"
            )));
        }
        let body_len = digests.len().checked_mul(SHA256_BYTES).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex("sidecar byte length overflow".to_owned())
        })?;
        let total_len = BLOCK_SIDECAR_HEADER_BYTES
            .checked_add(body_len)
            .ok_or_else(|| {
                LakeStoreError::InvalidBlockIndex("sidecar byte length overflow".to_owned())
            })?;
        let total_u64 = u64::try_from(total_len).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("sidecar byte length overflow".to_owned())
        })?;
        if total_u64 > MAX_SIDECAR_BYTES {
            return Err(LakeStoreError::InvalidBlockIndex(format!(
                "sidecar length {total_u64} exceeds maximum {MAX_SIDECAR_BYTES} bytes"
            )));
        }
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&BLOCK_SIDECAR_MAGIC);
        out.extend_from_slice(&BLOCK_SIDECAR_VERSION.to_le_bytes());
        out.extend_from_slice(&block_size.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&total_bytes.to_le_bytes());
        for digest in digests {
            out.extend_from_slice(digest);
        }
        Ok(out)
    }

    pub fn verify(
        bytes: Arc<[u8]>,
        sidecar: &BlockDigestSidecar,
    ) -> Result<VerifiedBlockSidecar, LakeStoreError> {
        VerifiedBlockSidecar::verify(bytes, sidecar)
    }
}

fn validate_sidecar_structure(
    bytes: &[u8],
    sidecar: &BlockDigestSidecar,
    expected_len_u64: u64,
) -> Result<(), LakeStoreError> {
    let header = bytes.get(..BLOCK_SIDECAR_HEADER_BYTES).ok_or_else(|| {
        LakeStoreError::InvalidBlockIndex("sidecar shorter than header".to_owned())
    })?;
    let magic = header
        .get(0..4)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("missing sidecar magic".to_owned()))?;
    if magic != BLOCK_SIDECAR_MAGIC {
        return Err(LakeStoreError::InvalidBlockIndex(
            "invalid block digest sidecar magic".to_owned(),
        ));
    }
    let version = read_u32_le(header, 4)?;
    if version != BLOCK_SIDECAR_VERSION {
        return Err(LakeStoreError::InvalidBlockIndex(format!(
            "unsupported block digest sidecar version {version}"
        )));
    }
    let block_size = read_u32_le(header, 8)?;
    if block_size != sidecar.block_size {
        return Err(LakeStoreError::InvalidBlockIndex(format!(
            "sidecar block_size {block_size} disagrees with descriptor {}",
            sidecar.block_size
        )));
    }
    let reserved = read_u32_le(header, 12)?;
    if reserved != 0 {
        return Err(LakeStoreError::InvalidBlockIndex(
            "non-zero reserved field in block digest sidecar header".to_owned(),
        ));
    }
    let total_bytes = read_u64_le(header, 16)?;
    if total_bytes != sidecar.total_bytes {
        return Err(LakeStoreError::InvalidBlockIndex(format!(
            "sidecar total_bytes {total_bytes} disagrees with descriptor {}",
            sidecar.total_bytes
        )));
    }
    let expected_len = usize::try_from(expected_len_u64).map_err(|_err| {
        LakeStoreError::InvalidBlockIndex("sidecar total byte length overflow".to_owned())
    })?;
    if bytes.len() != expected_len {
        return Err(LakeStoreError::InvalidBlockIndex(format!(
            "expected {expected_len} sidecar bytes for {} blocks, found {}",
            sidecar.block_count,
            bytes.len()
        )));
    }
    if sidecar.block_count == 1 {
        let block0 = hex::encode(raw_sidecar_block_digest_bytes(bytes, 0)?);
        if block0 != sidecar.whole_sha256 {
            return Err(LakeStoreError::InvalidBlockIndex(
                "single-block sidecar whole_sha256 disagrees with block 0 digest".to_owned(),
            ));
        }
    }
    Ok(())
}

fn raw_sidecar_block_digest_bytes(
    bytes: &[u8],
    block_index: u64,
) -> Result<[u8; 32], LakeStoreError> {
    let idx = usize::try_from(block_index).map_err(|_err| {
        LakeStoreError::InvalidBlockIndex(format!("block index {block_index} overflows usize"))
    })?;
    let rel = idx
        .checked_mul(SHA256_BYTES)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("sidecar offset overflow".to_owned()))?;
    let start = BLOCK_SIDECAR_HEADER_BYTES
        .checked_add(rel)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("sidecar offset overflow".to_owned()))?;
    let end = start
        .checked_add(SHA256_BYTES)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("sidecar offset overflow".to_owned()))?;
    let slice = bytes.get(start..end).ok_or_else(|| {
        LakeStoreError::InvalidBlockIndex(format!(
            "missing digest entry for block {block_index} in sidecar"
        ))
    })?;
    let mut digest = [0_u8; 32];
    digest.copy_from_slice(slice);
    Ok(digest)
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, LakeStoreError> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("header offset overflow".to_owned()))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("truncated sidecar header".to_owned()))?;
    let arr: [u8; 4] = slice
        .try_into()
        .map_err(|_err| LakeStoreError::InvalidBlockIndex("invalid header u32".to_owned()))?;
    Ok(u32::from_le_bytes(arr))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Result<u64, LakeStoreError> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("header offset overflow".to_owned()))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| LakeStoreError::InvalidBlockIndex("truncated sidecar header".to_owned()))?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_err| LakeStoreError::InvalidBlockIndex("invalid header u64".to_owned()))?;
    Ok(u64::from_le_bytes(arr))
}

#[derive(Debug, Clone)]
pub struct StreamingBlockHasher {
    block_size: u32,
    block_size_usize: usize,
    total_bytes: u64,
    whole_hasher: Sha256,
    block_hasher: Sha256,
    block_fill: usize,
    block_digests: Vec<[u8; 32]>,
}

impl StreamingBlockHasher {
    pub fn new(block_size: u32) -> Result<Self, LakeStoreError> {
        validate_block_size(block_size)?;
        let block_size_usize = usize::try_from(block_size).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("block_size overflows usize".to_owned())
        })?;
        Ok(Self {
            block_size,
            block_size_usize,
            total_bytes: 0,
            whole_hasher: Sha256::new(),
            block_hasher: Sha256::new(),
            block_fill: 0,
            block_digests: Vec::new(),
        })
    }

    #[must_use]
    pub const fn block_size(&self) -> u32 {
        self.block_size
    }

    #[must_use]
    pub const fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn update(&mut self, mut bytes: &[u8]) -> Result<(), LakeStoreError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let added = u64::try_from(bytes.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("chunk length overflows u64".to_owned())
        })?;
        self.total_bytes = self.total_bytes.checked_add(added).ok_or_else(|| {
            LakeStoreError::InvalidBlockIndex("segment length overflows u64".to_owned())
        })?;
        self.whole_hasher.update(bytes);
        while !bytes.is_empty() {
            let room = self
                .block_size_usize
                .checked_sub(self.block_fill)
                .ok_or_else(|| {
                    LakeStoreError::InvalidBlockIndex("block fill exceeds block size".to_owned())
                })?;
            let take = bytes.len().min(room);
            let (head, tail) = bytes.split_at(take);
            self.block_hasher.update(head);
            self.block_fill = self.block_fill.checked_add(take).ok_or_else(|| {
                LakeStoreError::InvalidBlockIndex("block fill overflow".to_owned())
            })?;
            if self.block_fill == self.block_size_usize {
                let finished = std::mem::replace(&mut self.block_hasher, Sha256::new());
                self.block_digests.push(finished.finalize().into());
                self.block_fill = 0;
            }
            bytes = tail;
        }
        Ok(())
    }

    fn finalize_raw(mut self) -> (String, Vec<[u8; 32]>, u64, u32) {
        if self.block_fill > 0 {
            self.block_digests.push(self.block_hasher.finalize().into());
        }
        let whole_sha256 = hex::encode::<[u8; 32]>(self.whole_hasher.finalize().into());
        (
            whole_sha256,
            self.block_digests,
            self.total_bytes,
            self.block_size,
        )
    }

    pub fn finish_inline(self) -> Result<BlockDigestIndex, LakeStoreError> {
        let (whole_sha256, digests, total_bytes, block_size) = self.finalize_raw();
        let index = BlockDigestIndex {
            block_size,
            total_bytes,
            whole_sha256,
            block_sha256s: digests.into_iter().map(hex::encode).collect(),
        };
        index.validate()?;
        Ok(index)
    }

    pub fn finish_sidecar(
        self,
        sidecar_path: String,
    ) -> Result<(BlockDigestSidecar, Vec<u8>), LakeStoreError> {
        validate_non_manifest_path(&sidecar_path)?;
        let (whole_sha256, digests, total_bytes, block_size) = self.finalize_raw();
        let block_count = u64::try_from(digests.len()).map_err(|_err| {
            LakeStoreError::InvalidBlockIndex("block digest count overflows u64".to_owned())
        })?;
        let sidecar_bytes = BinaryBlockDigests::encode(block_size, total_bytes, &digests)?;
        let index_sha256 = sha256_hex(&sidecar_bytes);
        let sidecar = BlockDigestSidecar {
            sidecar_path,
            index_sha256,
            block_size,
            total_bytes,
            whole_sha256,
            block_count,
        };
        sidecar.validate()?;
        Ok((sidecar, sidecar_bytes))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SegmentDescriptor {
    pub segment_id: String,
    pub kind: SegmentKind,
    pub object_path: String,
    pub index: BlockDigestSource,
    pub row_count: u64,
    pub created_at_commit_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<SegmentLayout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<u64>,
}

impl SegmentDescriptor {
    #[must_use]
    pub fn sidecar_path(&self) -> Option<&str> {
        self.index
            .sidecar()
            .map(|sidecar| sidecar.sidecar_path.as_str())
    }

    #[must_use]
    pub fn referenced_object_paths(&self) -> Vec<&str> {
        let mut paths = Vec::with_capacity(2);
        paths.push(self.object_path.as_str());
        if let Some(sidecar) = self.sidecar_path() {
            paths.push(sidecar);
        }
        paths
    }

    pub fn validate(&self, max_generation: Option<u64>) -> Result<(), LakeStoreError> {
        if self.segment_id.trim().is_empty()
            || self
                .segment_id
                .bytes()
                .any(|b| !b.is_ascii() || b.is_ascii_control())
        {
            return Err(LakeStoreError::InvalidManifest(
                "segment_id must be non-empty printable ASCII".to_owned(),
            ));
        }
        validate_non_manifest_path(&self.object_path)?;
        self.index.validate()?;
        if let Some(sidecar) = self.index.sidecar()
            && sidecar.sidecar_path.eq_ignore_ascii_case(&self.object_path)
        {
            return Err(LakeStoreError::InvalidManifest(format!(
                "segment `{}` sidecar_path must differ from object_path",
                self.segment_id
            )));
        }
        if let Some(layout) = &self.layout {
            layout.validate(self.row_count)?;
        }
        if let Some(superseded) = self.superseded_by {
            if superseded == 0 {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "segment `{}` has invalid superseded_by generation 0",
                    self.segment_id
                )));
            }
            if let Some(max_gen) = max_generation
                && superseded > max_gen
            {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "segment `{}` superseded_by {superseded} exceeds manifest generation {max_gen}",
                    self.segment_id
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SegmentManifest {
    pub format: String,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_manifest_sha256: Option<String>,
    pub snapshot: SnapshotPin,
    pub segments: Vec<SegmentDescriptor>,
    pub tombstoned_segments: Vec<String>,
}

impl SegmentManifest {
    pub fn validate(&self) -> Result<(), LakeStoreError> {
        let is_v1 = match self.format.as_str() {
            LAKE_MANIFEST_FORMAT_V1 => true,
            LAKE_MANIFEST_FORMAT_V2 => false,
            _ => {
                return Err(LakeStoreError::UnsupportedFormat {
                    found: self.format.clone(),
                    expected: LAKE_MANIFEST_FORMAT,
                });
            }
        };
        if self.generation == 0 {
            return Err(LakeStoreError::InvalidManifest(
                "manifest generation must be >= 1".to_owned(),
            ));
        }
        match (self.generation, self.parent_manifest_sha256.as_deref()) {
            (1, None) => {}
            (1, Some(_)) => {
                return Err(LakeStoreError::InvalidManifest(
                    "generation 1 manifest must not specify parent_manifest_sha256".to_owned(),
                ));
            }
            (_, None) => {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "generation {} manifest must specify parent_manifest_sha256",
                    self.generation
                )));
            }
            (_, Some(parent)) => validate_sha256_hex(parent, "parent_manifest_sha256")?,
        }
        self.snapshot.validate()?;
        self.validate_segments(is_v1)?;
        self.validate_tombstones()
    }

    fn validate_segments(&self, is_v1: bool) -> Result<(), LakeStoreError> {
        let mut seen_ids = BTreeSet::new();
        let mut seen_paths = BTreeSet::new();
        for segment in &self.segments {
            segment.validate(Some(self.generation))?;
            if is_v1 {
                if segment.index.sidecar().is_some() {
                    return Err(LakeStoreError::InvalidManifest(format!(
                        "segment `{}` uses a block digest sidecar in a v1 manifest",
                        segment.segment_id
                    )));
                }
                if segment.layout.is_some() {
                    return Err(LakeStoreError::InvalidManifest(format!(
                        "segment `{}` specifies v2 layout metadata in a v1 manifest",
                        segment.segment_id
                    )));
                }
            }
            if !seen_ids.insert(segment.segment_id.as_str()) {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "duplicate segment_id `{}`",
                    segment.segment_id
                )));
            }
            for path in segment.referenced_object_paths() {
                let normalized = path.to_ascii_lowercase();
                if !seen_paths.insert(normalized) {
                    return Err(LakeStoreError::InvalidManifest(format!(
                        "duplicate immutable object path `{path}` in manifest"
                    )));
                }
            }
        }
        Ok(())
    }

    fn validate_tombstones(&self) -> Result<(), LakeStoreError> {
        let mut seen = BTreeSet::new();
        for segment_id in &self.tombstoned_segments {
            if segment_id.trim().is_empty()
                || segment_id
                    .bytes()
                    .any(|b| !b.is_ascii() || b.is_ascii_control())
            {
                return Err(LakeStoreError::InvalidManifest(
                    "tombstoned_segments must contain non-empty printable ASCII segment_ids"
                        .to_owned(),
                ));
            }
            if !seen.insert(segment_id.as_str()) {
                return Err(LakeStoreError::InvalidManifest(format!(
                    "duplicate tombstoned segment_id `{segment_id}`"
                )));
            }
        }
        Ok(())
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>, LakeStoreError> {
        Ok(canonical_json(self)?.into_bytes())
    }

    pub fn digest_hex(&self) -> Result<String, LakeStoreError> {
        Ok(sha256_hex(&self.canonical_bytes()?))
    }

    #[must_use]
    pub fn active_segments(&self, kind: Option<SegmentKind>) -> Vec<&SegmentDescriptor> {
        let tombstoned: BTreeSet<&str> = self
            .tombstoned_segments
            .iter()
            .map(String::as_str)
            .collect();
        self.segments
            .iter()
            .filter(|segment| {
                segment.superseded_by.is_none()
                    && !tombstoned.contains(segment.segment_id.as_str())
                    && kind.is_none_or(|wanted| segment.kind == wanted)
            })
            .collect()
    }
}

#[derive(Debug, Default)]
struct PinRegistryState {
    counts: BTreeMap<u64, u64>,
    gc_floor: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ReaderPinRegistry {
    state: Arc<Mutex<PinRegistryState>>,
}

impl ReaderPinRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn pin(&self, generation: u64) -> ReaderPinGuard {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = state.counts.entry(generation).or_insert(0);
        *entry = entry.saturating_add(1);
        ReaderPinGuard {
            state: Arc::clone(&self.state),
            generation,
            released: false,
        }
    }

    pub fn try_pin(&self, generation: u64) -> Result<ReaderPinGuard, LakeStoreError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if generation < state.gc_floor {
            return Err(LakeStoreError::ManifestConflict(format!(
                "manifest generation {generation} already superseded by GC floor {}",
                state.gc_floor
            )));
        }
        let entry = state.counts.entry(generation).or_insert(0);
        *entry = entry.saturating_add(1);
        Ok(ReaderPinGuard {
            state: Arc::clone(&self.state),
            generation,
            released: false,
        })
    }

    #[must_use]
    pub fn advance_gc_floor(&self, current_generation: u64) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let cutoff = state
            .counts
            .keys()
            .next()
            .copied()
            .map_or(current_generation, |pinned| pinned.min(current_generation));
        state.gc_floor = state.gc_floor.max(cutoff);
        cutoff
    }

    #[must_use]
    pub fn oldest_pinned_generation(&self) -> Option<u64> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.counts.keys().next().copied()
    }

    #[must_use]
    pub fn active_pin_count(&self, generation: u64) -> u64 {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.counts.get(&generation).copied().unwrap_or(0)
    }
}

#[derive(Debug)]
pub struct ReaderPinGuard {
    state: Arc<Mutex<PinRegistryState>>,
    generation: u64,
    released: bool,
}

impl ReaderPinGuard {
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub fn release(mut self) {
        if !self.released {
            self.released = true;
            release_pin(&self.state, self.generation);
        }
    }
}

impl Drop for ReaderPinGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            release_pin(&self.state, self.generation);
        }
    }
}

fn release_pin(state: &Mutex<PinRegistryState>, generation: u64) {
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(count) = guard.counts.get_mut(&generation) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            guard.counts.remove(&generation);
        }
    }
}
