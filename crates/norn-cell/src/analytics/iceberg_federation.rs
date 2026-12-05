//! Apache Iceberg v2 external import/export federation connector for governed
//! Norn [`DatasetManifest`]s.
//!
//! Pure-Rust and target-independent (compiles cleanly on native and
//! `wasm32-unknown-unknown`):
//! - [`export_manifest_to_iceberg_v2`]: converts any committed
//!   [`DatasetManifest`] into a deterministic, Snowflake/Spark/Trino-consumable
//!   Apache Iceberg v2 `metadata.json` document and manifest data-file entry
//!   bundle, preserving exact [`TableSchema`] types, decimal precision/scale,
//!   valid-time bounds, and pinned Norn provenance (`definitions_version`,
//!   `model_hash`, `laws`, `mapping`, `binding`, `table.pin`, `manifest.hash`).
//! - [`import_iceberg_v2_to_dataset_plan`]: parses an external Iceberg v2
//!   `metadata.json` snapshot, validates `format-version == 2`, resolves the
//!   pinned or current snapshot, verifies column schema compatibility against a
//!   target Norn [`TableSchema`] (failing closed on incompatible types or
//!   missing required columns), and produces a governed [`IcebergImportPlan`]
//!   ready for [`DatasetManifest`] admission.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::vortex_format::{ColumnarFormat, dataset_cache_id_for_format};
use super::{Column, ColumnKind, FileFormat, TableSchema, ValidRange, hex_digest};
use crate::dataset_manifest::{
    DatasetManifest, MANIFEST_VERSION, ManifestCounts, ManifestFile, ManifestPins, ManifestSource,
};

/// Required Apache Iceberg table specification version (`2`).
pub const ICEBERG_FORMAT_VERSION_V2: u8 = 2;
/// Iceberg v2 manifest content type code for data files (`0` = DATA).
pub const ICEBERG_CONTENT_DATA: u8 = 0;

const UUID_DOMAIN: &[u8] = b"norn.iceberg.table-uuid.v2\0";
const SNAPSHOT_DOMAIN: &[u8] = b"norn.iceberg.snapshot-id.v2\0";
const PLAN_DOMAIN: &[u8] = b"norn.iceberg.import-plan.v2\0";

/// Errors produced by Apache Iceberg v2 federation export or import.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IcebergFederationError {
    /// Source Norn manifest failed basic well-formedness checks.
    #[error("invalid source dataset manifest: {0}")]
    InvalidManifest(String),
    /// Iceberg metadata JSON could not be parsed.
    #[error("invalid Iceberg metadata JSON: {0}")]
    InvalidJson(String),
    /// Iceberg `format-version` is not `2`.
    #[error("unsupported Iceberg format-version {0} (expected 2)")]
    UnsupportedFormatVersion(u8),
    /// Requested or current snapshot could not be resolved.
    #[error("missing Iceberg snapshot: {0}")]
    MissingSnapshot(String),
    /// Referenced schema ID does not exist in `schemas`.
    #[error("missing Iceberg schema id {0}")]
    MissingSchema(i32),
    /// A column required by the target Norn [`TableSchema`] is absent.
    #[error("Iceberg schema drift: missing column `{column}`")]
    MissingRequiredColumn {
        /// Missing Norn column identifier.
        column: String,
    },
    /// An Iceberg column's physical/logical type is incompatible with Norn's column kind.
    #[error("Iceberg schema drift on column `{column}`: expected {expected}, found `{actual}`")]
    IncompatibleColumnType {
        /// Column identifier.
        column: String,
        /// Expected Norn-compatible Iceberg type description.
        expected: String,
        /// Actual Iceberg type string found in `metadata.json`.
        actual: String,
    },
    /// A referenced data file uses an unsupported columnar format.
    #[error("unsupported Iceberg data file format `{0}` (expected PARQUET or VORTEX)")]
    UnsupportedFileFormat(String),
    /// A referenced data file is missing a valid path or 64-hex SHA-256 digest.
    #[error("invalid Iceberg data file entry: {0}")]
    InvalidDataFile(String),
}

impl IcebergFederationError {
    /// Stable machine-readable refusal code for diagnostics and audit logs.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidManifest(_) => "iceberg.invalid_manifest",
            Self::InvalidJson(_) => "iceberg.invalid_json",
            Self::UnsupportedFormatVersion(_) => "iceberg.unsupported_format_version",
            Self::MissingSnapshot(_) => "iceberg.missing_snapshot",
            Self::MissingSchema(_) => "iceberg.missing_schema",
            Self::MissingRequiredColumn { .. } => "iceberg.schema_drift.missing_column",
            Self::IncompatibleColumnType { .. } => "iceberg.schema_drift.incompatible_type",
            Self::UnsupportedFileFormat(_) => "iceberg.unsupported_file_format",
            Self::InvalidDataFile(_) => "iceberg.invalid_data_file",
        }
    }
}

/// One column field in an Apache Iceberg v2 struct schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergField {
    /// Positive 1-based Iceberg field identifier.
    pub id: i32,
    /// Column name.
    pub name: String,
    /// Whether the column is non-nullable (`!column.nullable`).
    pub required: bool,
    /// Iceberg primitive or logical type string (e.g., `string`, `decimal(38, 2)`,
    /// `boolean`, `timestamptz`, `date`).
    #[serde(rename = "type")]
    pub field_type: String,
    /// Optional field documentation (records `norn:opaque` for opaque JSON columns).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

/// An Apache Iceberg v2 table schema entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergSchema {
    /// Schema identifier referenced by `current-schema-id` and snapshots.
    #[serde(rename = "schema-id")]
    pub schema_id: i32,
    /// Always `"struct"` per Apache Iceberg v2 spec.
    #[serde(rename = "type")]
    pub schema_type: String,
    /// Ordered struct fields.
    pub fields: Vec<IcebergField>,
}

/// One partition transform field in an Iceberg v2 partition spec.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergPartitionField {
    /// Source column field ID.
    #[serde(rename = "source-id")]
    pub source_id: i32,
    /// Partition field ID.
    #[serde(rename = "field-id")]
    pub field_id: i32,
    /// Partition field name.
    pub name: String,
    /// Partition transform (e.g., `identity`, `day`, `bucket[16]`).
    pub transform: String,
}

/// An Apache Iceberg v2 partition specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergPartitionSpec {
    /// Partition spec identifier.
    #[serde(rename = "spec-id")]
    pub spec_id: i32,
    /// Partition fields (empty for unpartitioned tables).
    pub fields: Vec<IcebergPartitionField>,
}

/// One sort field in an Iceberg v2 sort order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergSortField {
    /// Transform applied before sorting.
    pub transform: String,
    /// Source column field ID.
    #[serde(rename = "source-id")]
    pub source_id: i32,
    /// Sort direction (`asc` or `desc`).
    pub direction: String,
    /// Null ordering (`nulls-first` or `nulls-last`).
    #[serde(rename = "null-order")]
    pub null_order: String,
}

/// An Apache Iceberg v2 sort order definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergSortOrder {
    /// Sort order identifier (`0` = unsorted).
    #[serde(rename = "order-id")]
    pub order_id: i32,
    /// Sort fields.
    pub fields: Vec<IcebergSortField>,
}

/// An Apache Iceberg v2 table snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergSnapshot {
    /// Unique positive snapshot ID.
    #[serde(rename = "snapshot-id")]
    pub snapshot_id: i64,
    /// Monotonically increasing Iceberg v2 sequence number.
    #[serde(rename = "sequence-number")]
    pub sequence_number: i64,
    /// Snapshot creation timestamp in milliseconds since Unix epoch.
    #[serde(rename = "timestamp-ms")]
    pub timestamp_ms: i64,
    /// Location of the manifest-list file for this snapshot.
    #[serde(rename = "manifest-list")]
    pub manifest_list: String,
    /// Snapshot summary map (`operation`, record/file totals, Norn provenance).
    pub summary: BTreeMap<String, String>,
    /// Schema ID active when this snapshot was written.
    #[serde(rename = "schema-id", default)]
    pub schema_id: Option<i32>,
}

/// One entry in the Iceberg v2 `snapshot-log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergSnapshotLogEntry {
    /// Timestamp in milliseconds since Unix epoch.
    #[serde(rename = "timestamp-ms")]
    pub timestamp_ms: i64,
    /// Snapshot identifier committed at `timestamp_ms`.
    #[serde(rename = "snapshot-id")]
    pub snapshot_id: i64,
}

/// Apache Iceberg Table Specification v2 `metadata.json` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergTableMetadataV2 {
    /// Iceberg specification format version (must be `2`).
    #[serde(rename = "format-version")]
    pub format_version: u8,
    /// Unique RFC 4122 UUID identifying the Iceberg table.
    #[serde(rename = "table-uuid")]
    pub table_uuid: String,
    /// Base table location URI (e.g., `s3://bucket/warehouse/shop_sale`).
    pub location: String,
    /// Highest assigned sequence number across snapshots.
    #[serde(rename = "last-sequence-number")]
    pub last_sequence_number: i64,
    /// Last update timestamp in milliseconds since Unix epoch.
    #[serde(rename = "last-updated-ms")]
    pub last_updated_ms: i64,
    /// Highest assigned column field ID.
    #[serde(rename = "last-column-id")]
    pub last_column_id: i32,
    /// Active schema identifier.
    #[serde(rename = "current-schema-id")]
    pub current_schema_id: i32,
    /// Table schemas.
    pub schemas: Vec<IcebergSchema>,
    /// Active partition spec ID.
    #[serde(rename = "default-spec-id")]
    pub default_spec_id: i32,
    /// Partition specs.
    #[serde(rename = "partition-specs")]
    pub partition_specs: Vec<IcebergPartitionSpec>,
    /// Highest assigned partition field ID.
    #[serde(rename = "last-partition-id")]
    pub last_partition_id: i32,
    /// Active sort order ID.
    #[serde(rename = "default-sort-order-id")]
    pub default_sort_order_id: i32,
    /// Sort orders.
    #[serde(rename = "sort-orders")]
    pub sort_orders: Vec<IcebergSortOrder>,
    /// Table properties carrying pinned Norn provenance and valid-time bounds.
    #[serde(default)]
    pub properties: BTreeMap<String, String>,
    /// Currently active snapshot ID, if any.
    #[serde(rename = "current-snapshot-id", default)]
    pub current_snapshot_id: Option<i64>,
    /// Committed snapshots.
    #[serde(default)]
    pub snapshots: Vec<IcebergSnapshot>,
    /// Append-only snapshot history log.
    #[serde(rename = "snapshot-log", default)]
    pub snapshot_log: Vec<IcebergSnapshotLogEntry>,
    /// Previous metadata file pointers.
    #[serde(rename = "metadata-log", default)]
    pub metadata_log: Vec<serde_json::Value>,
}

/// One Iceberg v2 manifest data-file entry paired with Norn's SHA-256 content hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergDataFileEntry {
    /// Iceberg v2 content type (`0` = DATA).
    pub content: u8,
    /// Immutable object URI of the columnar file.
    #[serde(rename = "file-path")]
    pub file_path: String,
    /// Uppercase columnar file format (`PARQUET` or `VORTEX`).
    #[serde(rename = "file-format")]
    pub file_format: String,
    /// Exact admitted record count in this data file.
    #[serde(rename = "record-count")]
    pub record_count: u64,
    /// Exact byte size of this data file.
    #[serde(rename = "file-size-in-bytes")]
    pub file_size_in_bytes: u64,
    /// Lowercase 64-hex SHA-256 content digest of the file.
    pub sha256: String,
}

/// Complete deterministic bundle produced by [`export_manifest_to_iceberg_v2`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcebergExportBundle {
    /// Structured Apache Iceberg v2 table metadata.
    pub metadata: IcebergTableMetadataV2,
    /// Canonical JSON representation of `metadata` (`metadata.json`).
    pub metadata_json: String,
    /// Lowercase hex SHA-256 digest of `metadata_json`.
    pub metadata_sha256: String,
    /// Manifest data-file entries referencing the immutable Parquet/Vortex files.
    pub manifest_entries: Vec<IcebergDataFileEntry>,
}

/// One validated immutable file in an [`IcebergImportPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IcebergPlannedFile {
    /// Immutable object URI.
    pub uri: String,
    /// Verified 64-hex lowercase SHA-256 content digest.
    pub sha256: String,
    /// Columnar format ([`ColumnarFormat::Parquet`] or [`ColumnarFormat::Vortex`]).
    pub format: ColumnarFormat,
    /// Admitted row count.
    pub rows: u64,
    /// Byte length.
    pub bytes: u64,
}

impl IcebergPlannedFile {
    /// Convert this planned file into a [`ManifestFile`] ready for [`DatasetManifest`].
    #[must_use]
    pub fn to_manifest_file(&self) -> ManifestFile {
        ManifestFile {
            uri: self.uri.clone(),
            sha256: self.sha256.clone(),
            rows: self.rows,
            bytes: self.bytes,
            format: self.format,
        }
    }
}

/// Governed import plan produced by [`import_iceberg_v2_to_dataset_plan`] for
/// admission into a Norn [`DatasetManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IcebergImportPlan {
    /// External Iceberg table UUID.
    pub table_uuid: String,
    /// External Iceberg table base location.
    pub location: String,
    /// Pinned Iceberg snapshot ID resolved by the import.
    pub snapshot_id: i64,
    /// Iceberg v2 sequence number of the resolved snapshot.
    pub sequence_number: i64,
    /// Iceberg schema ID validated against `target_table`.
    pub schema_id: i32,
    /// Target Norn [`TableSchema`] this plan was verified against.
    pub target_table: TableSchema,
    /// Content-addressed immutable Parquet/Vortex data files ready for admission.
    pub files: Vec<IcebergPlannedFile>,
    /// Total rows summed across `files`.
    pub total_rows: u64,
    /// Total bytes summed across `files`.
    pub total_bytes: u64,
    /// Source table properties preserved from Iceberg `metadata.json`.
    pub source_properties: BTreeMap<String, String>,
    /// Deterministic SHA-256 digest of this import plan.
    pub plan_sha256: String,
}

impl IcebergImportPlan {
    /// Build a ready-to-commit [`DatasetManifest`] from a single-file import
    /// plan, binding the cell's current [`ManifestPins`], markings, empty held
    /// file, and valid-time bounds.
    ///
    /// # Errors
    /// Returns [`IcebergFederationError::InvalidDataFile`] when the plan does
    /// not contain exactly one data file.
    pub fn to_dataset_manifest(
        &self,
        pins: ManifestPins,
        binding: BTreeMap<String, String>,
        markings: BTreeMap<String, Vec<String>>,
        held: ManifestFile,
        valid_time: Vec<ValidRange>,
    ) -> Result<DatasetManifest, IcebergFederationError> {
        let [planned] = self.files.as_slice() else {
            return Err(IcebergFederationError::InvalidDataFile(format!(
                "single-file manifest admission requires exactly 1 planned file, found {}",
                self.files.len()
            )));
        };
        let data = planned.to_manifest_file();
        let load = dataset_cache_id_for_format(
            &self.target_table,
            &data.sha256,
            &held.sha256,
            data.format,
        );
        let source_format = match data.format {
            ColumnarFormat::Parquet | ColumnarFormat::Vortex => FileFormat::Parquet,
        };
        Ok(DatasetManifest {
            version: MANIFEST_VERSION.to_owned(),
            object_type: self.target_table.name.clone(),
            load,
            source: ManifestSource {
                uri: format!("{}/metadata/snap-{}.json", self.location, self.snapshot_id),
                sha256: self.plan_sha256.clone(),
                format: source_format,
                bytes: self.total_bytes,
            },
            binding,
            table: self.target_table.clone(),
            pins,
            data,
            held,
            counts: ManifestCounts {
                source: self.total_rows,
                admitted: self.total_rows,
                held: BTreeMap::new(),
                findings: BTreeMap::new(),
                held_by_rules: 0,
            },
            valid_time,
            markings,
        })
    }
}

/// Export a committed Norn [`DatasetManifest`] into a deterministic Apache
/// Iceberg v2 `metadata.json` and manifest entry bundle.
///
/// # Errors
/// Returns [`IcebergFederationError::InvalidManifest`] when the manifest fails
/// version/table consistency checks or cannot be hashed.
pub fn export_manifest_to_iceberg_v2(
    manifest: &DatasetManifest,
    table_location: &str,
    exported_at_ms: i64,
) -> Result<IcebergExportBundle, IcebergFederationError> {
    if manifest.version != MANIFEST_VERSION {
        return Err(IcebergFederationError::InvalidManifest(format!(
            "unsupported manifest version `{}`",
            manifest.version
        )));
    }
    if manifest.table.name != manifest.object_type {
        return Err(IcebergFederationError::InvalidManifest(format!(
            "table name `{}` does not match object_type `{}`",
            manifest.table.name, manifest.object_type
        )));
    }
    if table_location.trim().is_empty() {
        return Err(IcebergFederationError::InvalidManifest(
            "table_location must not be empty".to_owned(),
        ));
    }
    let manifest_hash = manifest
        .hash()
        .map_err(|err| IcebergFederationError::InvalidManifest(err.to_string()))?;
    let clean_location = table_location.trim_end_matches('/').to_owned();
    let table_uuid = deterministic_uuid(&manifest.object_type, &clean_location);
    let snapshot_id = deterministic_snapshot_id(&manifest_hash);

    let fields = table_schema_to_iceberg_fields(&manifest.table)?;
    let last_column_id = i32::try_from(fields.len()).unwrap_or(i32::MAX);
    let schema = IcebergSchema {
        schema_id: 0,
        schema_type: "struct".to_owned(),
        fields,
    };

    let summary = build_snapshot_summary(manifest, &manifest_hash);
    let snapshot = IcebergSnapshot {
        snapshot_id,
        sequence_number: 1,
        timestamp_ms: exported_at_ms,
        manifest_list: format!("{clean_location}/metadata/snap-{snapshot_id}.avro"),
        summary,
        schema_id: Some(0),
    };

    let properties = build_norn_properties(manifest, &manifest_hash);
    let metadata = IcebergTableMetadataV2 {
        format_version: ICEBERG_FORMAT_VERSION_V2,
        table_uuid,
        location: clean_location,
        last_sequence_number: 1,
        last_updated_ms: exported_at_ms,
        last_column_id,
        current_schema_id: 0,
        schemas: vec![schema],
        default_spec_id: 0,
        partition_specs: vec![IcebergPartitionSpec {
            spec_id: 0,
            fields: Vec::new(),
        }],
        last_partition_id: 999,
        default_sort_order_id: 0,
        sort_orders: vec![IcebergSortOrder {
            order_id: 0,
            fields: Vec::new(),
        }],
        properties,
        current_snapshot_id: Some(snapshot_id),
        snapshots: vec![snapshot],
        snapshot_log: vec![IcebergSnapshotLogEntry {
            timestamp_ms: exported_at_ms,
            snapshot_id,
        }],
        metadata_log: Vec::new(),
    };

    let metadata_json = serde_json::to_string_pretty(&metadata)
        .map_err(|err| IcebergFederationError::InvalidJson(err.to_string()))?;
    let metadata_sha256 = hex_digest(metadata_json.as_bytes());
    let manifest_entries = vec![IcebergDataFileEntry {
        content: ICEBERG_CONTENT_DATA,
        file_path: manifest.data.uri.clone(),
        file_format: manifest.data.format.iceberg_file_format().to_owned(),
        record_count: manifest.data.rows,
        file_size_in_bytes: manifest.data.bytes,
        sha256: manifest.data.sha256.clone(),
    }];

    Ok(IcebergExportBundle {
        metadata,
        metadata_json,
        metadata_sha256,
        manifest_entries,
    })
}

/// Parse an external Apache Iceberg v2 `metadata.json` snapshot, verify its
/// format version, snapshot pin, column schema compatibility against
/// `target_table`, and data-file digests, and produce a governed
/// [`IcebergImportPlan`].
///
/// # Errors
/// Fails closed with a typed [`IcebergFederationError`] on malformed JSON,
/// non-v2 format versions, missing snapshots or schemas, schema drift,
/// unsupported columnar formats, or invalid SHA-256 digests.
pub fn import_iceberg_v2_to_dataset_plan(
    metadata_json: &str,
    data_files: &[IcebergDataFileEntry],
    target_table: &TableSchema,
    pinned_snapshot_id: Option<i64>,
) -> Result<IcebergImportPlan, IcebergFederationError> {
    let metadata: IcebergTableMetadataV2 = serde_json::from_str(metadata_json)
        .map_err(|err| IcebergFederationError::InvalidJson(err.to_string()))?;
    if metadata.format_version != ICEBERG_FORMAT_VERSION_V2 {
        return Err(IcebergFederationError::UnsupportedFormatVersion(
            metadata.format_version,
        ));
    }

    let wanted_snapshot_id = pinned_snapshot_id
        .or(metadata.current_snapshot_id)
        .ok_or_else(|| {
            IcebergFederationError::MissingSnapshot(
                "no pinned_snapshot_id supplied and current-snapshot-id is absent".to_owned(),
            )
        })?;
    let snapshot = metadata
        .snapshots
        .iter()
        .find(|snap| snap.snapshot_id == wanted_snapshot_id)
        .ok_or_else(|| {
            IcebergFederationError::MissingSnapshot(format!(
                "snapshot-id {wanted_snapshot_id} not found in metadata.snapshots"
            ))
        })?;

    let active_schema_id = snapshot.schema_id.unwrap_or(metadata.current_schema_id);
    let schema = metadata
        .schemas
        .iter()
        .find(|entry| entry.schema_id == active_schema_id)
        .ok_or(IcebergFederationError::MissingSchema(active_schema_id))?;

    validate_schema_compatibility(schema, target_table)?;

    let mut files = Vec::with_capacity(data_files.len());
    let mut total_rows = 0_u64;
    let mut total_bytes = 0_u64;
    for entry in data_files {
        let planned = validate_data_file(entry)?;
        total_rows = total_rows.checked_add(planned.rows).ok_or_else(|| {
            IcebergFederationError::InvalidDataFile("row count overflow".to_owned())
        })?;
        total_bytes = total_bytes.checked_add(planned.bytes).ok_or_else(|| {
            IcebergFederationError::InvalidDataFile("byte size overflow".to_owned())
        })?;
        files.push(planned);
    }

    let plan_seed = serde_json::json!({
        "tableUuid": &metadata.table_uuid,
        "location": &metadata.location,
        "snapshotId": snapshot.snapshot_id,
        "sequenceNumber": snapshot.sequence_number,
        "schemaId": active_schema_id,
        "tablePin": &target_table.pin,
        "files": &files,
    });
    let plan_sha256 = norn_ir::canonical::domain_hash_hex(PLAN_DOMAIN, &plan_seed)
        .map_err(|err| IcebergFederationError::InvalidJson(err.to_string()))?;

    Ok(IcebergImportPlan {
        table_uuid: metadata.table_uuid,
        location: metadata.location,
        snapshot_id: snapshot.snapshot_id,
        sequence_number: snapshot.sequence_number,
        schema_id: active_schema_id,
        target_table: target_table.clone(),
        files,
        total_rows,
        total_bytes,
        source_properties: metadata.properties,
        plan_sha256,
    })
}

fn build_snapshot_summary(
    manifest: &DatasetManifest,
    manifest_hash: &str,
) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("operation".to_owned(), "append".to_owned()),
        ("added-data-files".to_owned(), "1".to_owned()),
        ("added-records".to_owned(), manifest.data.rows.to_string()),
        (
            "added-files-size".to_owned(),
            manifest.data.bytes.to_string(),
        ),
        ("total-data-files".to_owned(), "1".to_owned()),
        ("total-records".to_owned(), manifest.data.rows.to_string()),
        (
            "total-files-size".to_owned(),
            manifest.data.bytes.to_string(),
        ),
        ("norn.manifest.hash".to_owned(), manifest_hash.to_owned()),
        ("norn.table.pin".to_owned(), manifest.table.pin.clone()),
    ])
}

fn build_norn_properties(
    manifest: &DatasetManifest,
    manifest_hash: &str,
) -> BTreeMap<String, String> {
    let mut props = BTreeMap::new();
    props.insert("format-version".to_owned(), "2".to_owned());
    props.insert(
        "write.format.default".to_owned(),
        manifest.data.format.as_str().to_owned(),
    );
    props.insert("norn.object_type".to_owned(), manifest.object_type.clone());
    props.insert("norn.manifest.version".to_owned(), manifest.version.clone());
    props.insert("norn.manifest.hash".to_owned(), manifest_hash.to_owned());
    props.insert("norn.manifest.load".to_owned(), manifest.load.clone());
    props.insert("norn.table.pin".to_owned(), manifest.table.pin.clone());
    props.insert(
        "norn.pins.definitions_version".to_owned(),
        manifest.pins.definitions_version.to_string(),
    );
    props.insert(
        "norn.pins.model_hash".to_owned(),
        manifest.pins.model_hash.clone(),
    );
    props.insert(
        "norn.pins.binding".to_owned(),
        manifest.pins.binding.clone(),
    );
    props.insert(
        "norn.pins.mapping".to_owned(),
        manifest.pins.mapping.clone(),
    );
    props.insert("norn.pins.laws".to_owned(), manifest.pins.laws.clone());
    props.insert(
        "norn.data.format".to_owned(),
        manifest.data.format.as_str().to_owned(),
    );
    props.insert("norn.data.sha256".to_owned(), manifest.data.sha256.clone());
    for range in &manifest.valid_time {
        props.insert(
            format!("norn.valid_time.{}.from", range.column),
            range.from.clone(),
        );
        props.insert(
            format!("norn.valid_time.{}.to", range.column),
            range.to.clone(),
        );
    }
    for (column, marks) in &manifest.markings {
        if !marks.is_empty() {
            props.insert(format!("norn.markings.{column}"), marks.join(","));
        }
    }
    props
}

fn table_schema_to_iceberg_fields(
    table: &TableSchema,
) -> Result<Vec<IcebergField>, IcebergFederationError> {
    let mut fields = Vec::with_capacity(table.columns.len());
    for (idx, column) in table.columns.iter().enumerate() {
        let field_id = i32::try_from(idx.saturating_add(1)).map_err(|_err| {
            IcebergFederationError::InvalidManifest("table column count exceeds i32".to_owned())
        })?;
        let (field_type, doc) = column_kind_to_iceberg(column);
        fields.push(IcebergField {
            id: field_id,
            name: column.id.clone(),
            required: !column.nullable,
            field_type,
            doc,
        });
    }
    Ok(fields)
}

fn column_kind_to_iceberg(column: &Column) -> (String, Option<String>) {
    match column.kind {
        ColumnKind::Text => ("string".to_owned(), None),
        ColumnKind::Integer => ("decimal(38, 0)".to_owned(), None),
        ColumnKind::Decimal { scale } => (format!("decimal(38, {scale})"), None),
        ColumnKind::Boolean => ("boolean".to_owned(), None),
        ColumnKind::Timestamp => ("timestamptz".to_owned(), None),
        ColumnKind::Date => ("date".to_owned(), None),
        ColumnKind::Opaque => ("string".to_owned(), Some("norn:opaque".to_owned())),
    }
}

fn validate_schema_compatibility(
    schema: &IcebergSchema,
    target_table: &TableSchema,
) -> Result<(), IcebergFederationError> {
    let by_name: BTreeMap<&str, &IcebergField> = schema
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    for column in &target_table.columns {
        let Some(field) = by_name.get(column.id.as_str()) else {
            return Err(IcebergFederationError::MissingRequiredColumn {
                column: column.id.clone(),
            });
        };
        if !is_iceberg_type_compatible(column.kind, &field.field_type) {
            let (expected, _doc) = column_kind_to_iceberg(column);
            return Err(IcebergFederationError::IncompatibleColumnType {
                column: column.id.clone(),
                expected,
                actual: field.field_type.clone(),
            });
        }
    }
    Ok(())
}

fn is_iceberg_type_compatible(kind: ColumnKind, raw_type: &str) -> bool {
    let normalized = raw_type.trim().to_ascii_lowercase();
    match kind {
        ColumnKind::Text | ColumnKind::Opaque => normalized == "string",
        ColumnKind::Boolean => normalized == "boolean",
        ColumnKind::Timestamp => normalized == "timestamptz" || normalized == "timestamp",
        ColumnKind::Date => normalized == "date",
        ColumnKind::Integer => {
            normalized == "long"
                || normalized == "int"
                || parse_iceberg_decimal(&normalized)
                    .is_some_and(|(precision, scale)| precision <= 38 && scale == 0)
        }
        ColumnKind::Decimal { scale } => parse_iceberg_decimal(&normalized)
            .is_some_and(|(precision, actual_scale)| precision <= 38 && actual_scale == scale),
    }
}

fn parse_iceberg_decimal(raw: &str) -> Option<(u32, u32)> {
    let inner = raw.strip_prefix("decimal(")?.strip_suffix(')')?;
    let (p_str, s_str) = inner.split_once(',')?;
    let precision = p_str.trim().parse::<u32>().ok()?;
    let scale = s_str.trim().parse::<u32>().ok()?;
    (precision >= 1 && scale <= precision).then_some((precision, scale))
}

fn validate_data_file(
    entry: &IcebergDataFileEntry,
) -> Result<IcebergPlannedFile, IcebergFederationError> {
    if entry.content != ICEBERG_CONTENT_DATA {
        return Err(IcebergFederationError::InvalidDataFile(format!(
            "unsupported Iceberg content type {} (only DATA=0 is admitted)",
            entry.content
        )));
    }
    if entry.file_path.trim().is_empty() {
        return Err(IcebergFederationError::InvalidDataFile(
            "data file path must not be empty".to_owned(),
        ));
    }
    let format = ColumnarFormat::parse_format(&entry.file_format)
        .map_err(|_err| IcebergFederationError::UnsupportedFileFormat(entry.file_format.clone()))?;
    if !is_valid_sha256_hex(&entry.sha256) {
        return Err(IcebergFederationError::InvalidDataFile(format!(
            "data file `{}` has invalid SHA-256 digest `{}`",
            entry.file_path, entry.sha256
        )));
    }
    Ok(IcebergPlannedFile {
        uri: entry.file_path.clone(),
        sha256: entry.sha256.clone(),
        format,
        rows: entry.record_count,
        bytes: entry.file_size_in_bytes,
    })
}

fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn deterministic_uuid(object_type: &str, location: &str) -> String {
    let mut preimage = Vec::new();
    preimage.extend_from_slice(UUID_DOMAIN);
    preimage.extend_from_slice(object_type.as_bytes());
    preimage.push(0);
    preimage.extend_from_slice(location.as_bytes());
    let digest = hex_digest(&preimage);
    let mut chars = digest.chars();
    let take = |iter: &mut std::str::Chars<'_>, n: usize| -> String { iter.take(n).collect() };
    let p1 = take(&mut chars, 8);
    let p2 = take(&mut chars, 4);
    let p3 = take(&mut chars, 4);
    let p4 = take(&mut chars, 4);
    let p5 = take(&mut chars, 12);
    format!("{p1}-{p2}-{p3}-{p4}-{p5}")
}

fn deterministic_snapshot_id(manifest_hash: &str) -> i64 {
    let mut preimage = Vec::new();
    preimage.extend_from_slice(SNAPSHOT_DOMAIN);
    preimage.extend_from_slice(manifest_hash.as_bytes());
    let digest = hex_digest(&preimage);
    let hex_prefix: String = digest.chars().take(16).collect();
    let raw = u64::from_str_radix(&hex_prefix, 16).unwrap_or(1);
    let positive = raw & 0x7FFF_FFFF_FFFF_FFFF;
    i64::try_from(positive.max(1)).unwrap_or(1)
}
