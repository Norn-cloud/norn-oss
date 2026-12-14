//! Governed Lake & Apache Iceberg v2 federation routes:
//! - `GET /v1/datasets/{type}:iceberg`
//! - `POST /v1/datasets:import-iceberg`

use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::analytics::iceberg_federation::{
    IcebergDataFileEntry, IcebergFederationError, export_manifest_to_iceberg_v2,
    import_iceberg_v2_to_dataset_plan,
};
use norn_cell::dataset_manifest::{DatasetRequest, ManifestFile};
use norn_cell::engine::SqlEngine;
use norn_cell::export::EXPORT_FORMAT;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::authz::Operation;
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, uniform_gate};
use crate::refusal::{Refusal, RefusalCategory};
use crate::scope::ScopeQuery;

/// Interop metadata derived via `norn-projections::interop` for a dataset export.
#[derive(Debug, Clone)]
pub struct LakeInteropContext {
    /// Scoped opaque resource identifier (`ExportScope::resource_id`).
    pub resource_id: String,
    /// Optional DCAT-AP JSON-LD catalog projection for the technical view.
    pub dcat_catalog: Option<serde_json::Value>,
}

/// Query parameters for `GET /v1/datasets/{type}:iceberg`.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct IcebergExportQuery {
    /// Organization scope.
    pub org_id: Option<String>,
    /// Environment scope.
    pub environment_id: Option<String>,
    /// Optional table base URI override for the exported Iceberg v2 metadata.
    pub location: Option<String>,
}

/// One Iceberg v2 manifest data-file entry in wire JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornIcebergDataFile {
    /// Iceberg manifest content code (`0` = DATA).
    #[serde(default)]
    pub content: u8,
    /// Immutable object-store URI or path.
    pub file_path: String,
    /// Columnar format name (`PARQUET` or `VORTEX`).
    pub file_format: String,
    /// Row count in this file.
    pub record_count: u64,
    /// Byte length of this file.
    pub file_size_in_bytes: u64,
    /// 64-character lowercase hex SHA-256 content digest.
    pub sha256: String,
}

impl From<IcebergDataFileEntry> for NornIcebergDataFile {
    fn from(entry: IcebergDataFileEntry) -> Self {
        Self {
            content: entry.content,
            file_path: entry.file_path,
            file_format: entry.file_format,
            record_count: entry.record_count,
            file_size_in_bytes: entry.file_size_in_bytes,
            sha256: entry.sha256,
        }
    }
}

impl From<&NornIcebergDataFile> for IcebergDataFileEntry {
    fn from(entry: &NornIcebergDataFile) -> Self {
        Self {
            content: entry.content,
            file_path: entry.file_path.clone(),
            file_format: entry.file_format.clone(),
            record_count: entry.record_count,
            file_size_in_bytes: entry.file_size_in_bytes,
            sha256: entry.sha256.clone(),
        }
    }
}

/// Wire response for `GET /v1/datasets/{type}:iceberg`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornIcebergExport {
    /// Stable response contract format tag.
    pub format: String,
    /// Admitted object type whose committed dataset manifest was exported.
    pub object_type: String,
    /// Snapshot token authorized by sealed export disclosure (`c<commit>` or `l<load>`).
    pub snapshot: String,
    /// Cell commit-export contract version (`norn.cell.export/5`).
    pub cell_export_format: String,
    /// Scoped opaque interop resource identifier (`norn-projections::interop`).
    pub interop_resource_id: String,
    /// SHA-256 digest of the canonical Iceberg v2 `metadata.json`.
    pub metadata_sha256: String,
    /// Apache Iceberg v2 `metadata.json` document.
    pub metadata: serde_json::Value,
    /// Immutable Parquet/Vortex manifest data-file entries.
    pub manifest_entries: Vec<NornIcebergDataFile>,
    /// Optional W3C DCAT-AP JSON-LD catalog projection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dcat_catalog: Option<serde_json::Value>,
}

/// Request body for `POST /v1/datasets:import-iceberg`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IcebergImportRequest {
    /// Target admitted object type to validate against and optionally bind.
    pub object_type: String,
    /// External Apache Iceberg v2 `metadata.json` object.
    pub metadata: serde_json::Value,
    /// Content-addressed Parquet or Vortex data files belonging to the snapshot.
    pub data_files: Vec<NornIcebergDataFile>,
    /// Optional Iceberg snapshot ID to pin (defaults to `current-snapshot-id`).
    #[serde(default)]
    pub pinned_snapshot_id: Option<i64>,
    /// Optional idempotency key when `commit` is `true`.
    #[serde(default)]
    pub request_key: Option<String>,
    /// When `true`, commit the single-file dataset manifest into the cell ledger.
    #[serde(default)]
    pub commit: bool,
}

/// One validated planned file in [`NornIcebergImportPlan`].
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornIcebergPlannedFile {
    /// Immutable URI or object-store path.
    pub uri: String,
    /// Normalized columnar format (`parquet` or `vortex`).
    pub format: String,
    /// 64-character lowercase hex SHA-256 digest.
    pub sha256: String,
    /// Row count.
    pub rows: u64,
    /// Byte length.
    pub bytes: u64,
}

/// Wire response for `POST /v1/datasets:import-iceberg`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornIcebergImportPlan {
    /// Stable response contract format tag.
    pub format: String,
    /// Target admitted object type.
    pub object_type: String,
    /// Scoped opaque interop resource identifier.
    pub interop_resource_id: String,
    /// Deterministic SHA-256 digest of the import plan.
    pub plan_sha256: String,
    /// External Iceberg table UUID.
    pub table_uuid: String,
    /// External Iceberg table base location.
    pub location: String,
    /// Resolved Iceberg snapshot ID.
    pub snapshot_id: i64,
    /// Iceberg v2 sequence number.
    pub sequence_number: i64,
    /// Validated Iceberg schema ID.
    pub schema_id: i32,
    /// Target Norn table pin digest.
    pub table_pin: String,
    /// Total rows across planned data files.
    pub total_rows: u64,
    /// Total bytes across planned data files.
    pub total_bytes: u64,
    /// Validated data files ready for admission.
    pub files: Vec<NornIcebergPlannedFile>,
    /// Whether the plan was committed as a live `DatasetManifest`.
    pub committed: bool,
    /// Committed manifest hash when `committed` is `true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_hash: Option<String>,
}

fn iceberg_refusal(error: &IcebergFederationError) -> Refusal {
    Refusal::new(
        StatusCode::BAD_REQUEST,
        error.code(),
        "iceberg federation request was refused",
        error.to_string(),
    )
    .with_category(RefusalCategory::Invalid)
}

/// Export a committed [`norn_cell::dataset_manifest::DatasetManifest`] for
/// `object_type` as an Apache Iceberg v2 `metadata.json` bundle under the
/// cell's uniform read gate and sealed export disclosure check.
///
/// # Errors
/// Refuses unauthorized callers (403), missing dataset manifests (404), or
/// invalid export locations (400).
#[utoipa::path(
    get,
    path = "/v1/datasets/{type}:iceberg",
    params(("type" = String, Path, description = "Admitted object type with a committed dataset manifest."), IcebergExportQuery),
    responses(
        (status = 200, description = "Deterministic Apache Iceberg v2 metadata bundle and DCAT interop context.", body = NornIcebergExport),
        (status = 400, description = "The request was refused as invalid.", body = Refusal),
        (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal),
        (status = 404, description = "No committed dataset manifest exists for this object type.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal)
    )
)]
pub fn export_iceberg<E: SqlEngine>(
    host: &DevHost<E>,
    query: &IcebergExportQuery,
    actor: Option<&str>,
    object_type: &str,
    access: &dyn ObjectAccess,
    now_ms: u64,
    interop: LakeInteropContext,
) -> Result<NornIcebergExport, Refusal> {
    let scope = ScopeQuery {
        org_id: query.org_id.clone(),
        environment_id: query.environment_id.clone(),
    };
    if !uniform_gate(host, &scope, actor, object_type, access)? {
        return Err(crate::authz::read_denied());
    }
    let guard = host.cell()?;
    let store = guard.owner();
    let permit = crate::privacy::disclosure::admit_export(host, store, access, actor, object_type)?;
    let (_source, snapshot) = permit.into_parts();
    let manifest = store
        .dataset_manifest(norn_cell::MAIN_WORLD, object_type)
        .map_err(Refusal::host)?
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::NOT_FOUND,
                "dataset.not_found",
                "no dataset manifest for this type",
                format!("load a dataset for `{object_type}` before exporting Iceberg metadata"),
            )
            .with_category(RefusalCategory::Visibility)
        })?;
    let default_location = format!("norn://{}/datasets/{object_type}", host.scope().key());
    let table_location = query
        .location
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&default_location);
    let exported_at_ms = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let bundle = export_manifest_to_iceberg_v2(&manifest.manifest, table_location, exported_at_ms)
        .map_err(|error| iceberg_refusal(&error))?;
    let metadata = serde_json::to_value(&bundle.metadata).map_err(Refusal::host)?;
    Ok(NornIcebergExport {
        format: "norn.lake.iceberg_export/1".to_owned(),
        object_type: object_type.to_owned(),
        snapshot,
        cell_export_format: EXPORT_FORMAT.to_owned(),
        interop_resource_id: interop.resource_id,
        metadata_sha256: bundle.metadata_sha256,
        metadata,
        manifest_entries: bundle
            .manifest_entries
            .into_iter()
            .map(NornIcebergDataFile::from)
            .collect(),
        dcat_catalog: interop.dcat_catalog,
    })
}

fn commit_iceberg_plan<E: SqlEngine>(
    host: &DevHost<E>,
    request: &IcebergImportRequest,
    table: &norn_cell::analytics::TableSchema,
    plan: &norn_cell::analytics::iceberg_federation::IcebergImportPlan,
) -> Result<String, Refusal> {
    let (pins, markings) = {
        let guard = host.cell()?;
        let store = guard.owner();
        let mapping_pin = format!("iceberg.v2@{}", plan.plan_sha256);
        let pins = store
            .dataset_pins(&request.object_type, &BTreeMap::new(), &mapping_pin)
            .map_err(Refusal::host)?;
        let markings = store
            .dataset_markings(&request.object_type, table)
            .map_err(Refusal::host)?;
        (pins, markings)
    };
    let empty_held_sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let held = ManifestFile::parquet(
        format!("{}/held/empty.parquet", plan.location),
        empty_held_sha.to_owned(),
        0,
        0,
    );
    let manifest = plan
        .to_dataset_manifest(pins, BTreeMap::new(), markings, held, Vec::new())
        .map_err(|error| iceberg_refusal(&error))?;
    let keyed = request.request_key.as_deref().map(|key| DatasetRequest {
        key: key.to_owned(),
        fingerprint: plan.plan_sha256.clone(),
    });
    let (hash, _receipt) = host
        .cell()?
        .commit_dataset_manifest(&manifest, keyed.as_ref())
        .map_err(|error| {
            if let norn_cell::CellError::DatasetRefused { code, detail } = error {
                return Refusal::new(
                    StatusCode::CONFLICT,
                    code,
                    "the dataset manifest was not committed",
                    detail,
                )
                .with_category(RefusalCategory::Conflict);
            }
            if let norn_cell::CellError::IdempotencyConflict(detail) = error {
                return Refusal::new(
                    StatusCode::CONFLICT,
                    "dataset.request_conflict",
                    "request key was already used for another dataset import",
                    detail,
                )
                .with_category(RefusalCategory::Conflict);
            }
            Refusal::host(error)
        })?;
    Ok(hash)
}

/// Validate an external Apache Iceberg v2 `metadata.json` snapshot against an
/// admitted Norn object type's schema, producing a deterministic
/// [`NornIcebergImportPlan`] and optionally committing a single-file
/// `DatasetManifest`.
///
/// # Errors
/// Refuses unauthorized callers (403), unknown object types (404), schema drift
/// or malformed Iceberg v2 metadata (400), or duplicate/conflicting request keys (409).
#[utoipa::path(
    post,
    path = "/v1/datasets:import-iceberg",
    params(ScopeQuery),
    request_body = IcebergImportRequest,
    responses(
        (status = 200, description = "Validated Iceberg v2 import plan (and committed manifest hash when commit=true).", body = NornIcebergImportPlan),
        (status = 400, description = "Iceberg schema drift or invalid metadata.", body = Refusal),
        (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal),
        (status = 404, description = "Target object type does not exist.", body = Refusal),
        (status = 409, description = "Conflicting request key.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal)
    )
)]
pub fn import_iceberg<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &IcebergImportRequest,
    interop: LakeInteropContext,
) -> Result<NornIcebergImportPlan, Refusal> {
    crate::definition_routes::authorize(
        host,
        scope,
        actor,
        Operation::SyncSource("upload".to_owned()),
    )?;
    let table = {
        let guard = host.cell()?;
        let store = guard.owner();
        store
            .analytics_table(&request.object_type)
            .map_err(|error| {
                if matches!(error, norn_cell::CellError::UnknownObjectType(_)) {
                    return Refusal::new(
                        StatusCode::NOT_FOUND,
                        "dataset.unknown_object_type",
                        "unknown target object type",
                        format!("`{}` is not an admitted object type", request.object_type),
                    )
                    .with_category(RefusalCategory::Visibility);
                }
                Refusal::host(error)
            })?
    };
    let metadata_json = serde_json::to_string(&request.metadata).map_err(Refusal::host)?;
    let data_files: Vec<IcebergDataFileEntry> = request
        .data_files
        .iter()
        .map(IcebergDataFileEntry::from)
        .collect();
    let plan = import_iceberg_v2_to_dataset_plan(
        &metadata_json,
        &data_files,
        &table,
        request.pinned_snapshot_id,
    )
    .map_err(|error| iceberg_refusal(&error))?;

    let manifest_hash = if request.commit {
        Some(commit_iceberg_plan(host, request, &table, &plan)?)
    } else {
        None
    };
    let committed = manifest_hash.is_some();

    Ok(NornIcebergImportPlan {
        format: "norn.lake.iceberg_import/1".to_owned(),
        object_type: request.object_type.clone(),
        interop_resource_id: interop.resource_id,
        plan_sha256: plan.plan_sha256,
        table_uuid: plan.table_uuid,
        location: plan.location,
        snapshot_id: plan.snapshot_id,
        sequence_number: plan.sequence_number,
        schema_id: plan.schema_id,
        table_pin: plan.target_table.pin,
        total_rows: plan.total_rows,
        total_bytes: plan.total_bytes,
        files: plan
            .files
            .into_iter()
            .map(|file| NornIcebergPlannedFile {
                uri: file.uri,
                format: file.format.as_str().to_owned(),
                sha256: file.sha256,
                rows: file.rows,
                bytes: file.bytes,
            })
            .collect(),
        committed,
        manifest_hash,
    })
}
