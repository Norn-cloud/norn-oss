//! Shared verified byte-upload intake into an already-admitted pinned typed
//! mapping (hosted `POST /v1/uploads/{id}:ingest` and local `norn test` upload
//! ingest).

use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::mapping_bundle::MappingInput;
use norn_ir::mapping::{MappingDocument, MappingIr};
use norn_ir::source_schema::{NormalizedType, SourceSchemaIr};
use norn_ir::{ArtifactEnvelope, ArtifactKind, RuntimeValue};
use norn_kernel::Observed;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{parse_csv, sha256_hex};
use crate::host::{DevHost, Ingested, WorkBudget};
use crate::pull::{PullProfile, Row, observation};
use crate::refusal::{Refusal, codes as refusal_codes};
use crate::sources::{
    CELL_INSTANCE, REPORT_MAPPING, REPORT_SOURCE, UploadRun, report_upload, rfc3339,
};

/// Request parameters for verified upload ingest into an admitted mapping.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PinnedIngestRequest {
    /// Already-admitted mapping artifact id.
    pub mapping: String,
    /// Optional Norn1 semantic digest pin of the admitted mapping envelope.
    #[serde(default)]
    pub mapping_sha256: Option<String>,
    /// Dataset id in the mapping's pinned source schema (required for CSV or
    /// bare JSON-array uploads; optional for JSON `snapshot`/`incremental`
    /// exports whose rows each carry `dataset`).
    #[serde(default)]
    pub dataset: Option<String>,
    /// Optional source system name; defaults to the pinned source schema's system.
    #[serde(default)]
    pub source: Option<String>,
    /// Optional connector instance; defaults to the pinned source schema's instance.
    #[serde(default)]
    pub connector_instance: Option<String>,
    /// Optional expected SHA-256 of the uploaded bytes (`UPLOAD-DIGEST-1`).
    #[serde(default)]
    pub sha256: Option<String>,
    /// Optional monotonic source version for rows that carry no per-row version;
    /// defaults to `sha256:<upload_sha256>`.
    #[serde(default)]
    pub source_version: Option<String>,
    /// Optional CSV column header/id providing `source_id`; defaults to an `id`
    /// or `name` column when present, else `<uri>#row=<1-based-index>`.
    #[serde(default)]
    pub id_column: Option<String>,
}

/// Verified upload context supplied by the host or scenario harness.
#[derive(Clone, Copy)]
pub struct PinnedUploadContext<'a> {
    pub upload_id: &'a str,
    pub uri: &'a str,
    pub file_name: &'a str,
    pub recorded_sha256: &'a str,
    pub actor: &'a str,
    pub started_ms: u64,
    pub now_ms: u64,
    pub max_rows: usize,
    pub budget: Option<WorkBudget>,
}

/// Outcome of ingesting a verified upload through an admitted mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedIngestReceipt {
    pub upload_id: String,
    pub uri: String,
    pub sha256: String,
    pub source: String,
    pub mapping: String,
    pub mapping_sha256: String,
    pub captured_at: String,
    pub rows: u64,
    pub landed: u64,
    pub already_landed: u64,
    pub quarantined: u64,
    pub quarantine_reasons: BTreeMap<String, u64>,
    pub quarantine: Vec<Value>,
    pub pages: usize,
    pub commits: usize,
    pub next: Option<usize>,
}

impl PinnedIngestReceipt {
    /// Canonical JSON representation shared by hosted and local upload ingest.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "uploadId": self.upload_id,
            "uri": self.uri,
            "sha256": self.sha256,
            "source": self.source,
            "mapping": self.mapping,
            "mappingSha256": self.mapping_sha256,
            "capturedAt": self.captured_at,
            "rows": self.rows,
            "landed": self.landed,
            "alreadyLanded": self.already_landed,
            "quarantined": self.quarantined,
            "quarantineReasons": self.quarantine_reasons,
            "quarantine": self.quarantine,
            "pages": self.pages,
            "commits": self.commits,
            "next": self.next,
        })
    }
}

/// Outcome counts and `MAP-EXPLAIN-1` quarantine explanations for one batch.
pub struct OutcomeSummary {
    pub landed: u64,
    pub already: u64,
    pub quarantined: u64,
    pub reasons: BTreeMap<String, u64>,
    pub explained: Vec<Value>,
}

/// Summarize landed, replayed, and quarantined rows from an ingested batch.
#[must_use]
pub fn summarize_ingest_outcomes(
    outcomes: &[Ingested],
    batch: &[(Observed<RuntimeValue>, MappingInput)],
) -> OutcomeSummary {
    let (mut landed, mut already, mut quarantined) = (0_u64, 0_u64, 0_u64);
    let mut reasons: BTreeMap<String, u64> = BTreeMap::new();
    let mut explained = Vec::new();
    for (row, (raw, input)) in outcomes.iter().zip(batch) {
        match &row.outcome {
            norn_cell::MappingOutcome::Landed => landed = landed.saturating_add(1),
            norn_cell::MappingOutcome::AlreadyLanded => already = already.saturating_add(1),
            norn_cell::MappingOutcome::Quarantined(why) => {
                quarantined = quarantined.saturating_add(1);
                for code in row.outcome.codes() {
                    let count = reasons.entry(code).or_insert(0);
                    *count = count.saturating_add(1);
                }
                explained.extend(why.iter().map(|reason| {
                    json!({
                        "record": raw.provenance.source_id,
                        "dataset": input.dataset,
                        "code": reason.code,
                        "map": reason.map,
                        "field": reason.field,
                        "value": reason.value,
                        "expected": reason.expected,
                        "reason": reason.reason,
                    })
                }));
            }
        }
    }
    OutcomeSummary {
        landed,
        already,
        quarantined,
        reasons,
        explained,
    }
}

fn upload_refusal(status: StatusCode, code: &str, message: &str) -> Refusal {
    Refusal::new(status, code, message, message)
}

struct PinnedTarget {
    mapping_id: String,
    mapping_sha256: String,
    source_system: String,
    connector_instance: String,
    field_types: BTreeMap<(String, String), NormalizedType>,
}

fn decode_admitted_mapping<E: SqlEngine>(
    host: &DevHost<E>,
    request: &PinnedIngestRequest,
) -> Result<(MappingIr, String), Refusal> {
    let mapping_json = host.installed_artifact(&request.mapping)?.ok_or_else(|| {
        upload_refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "upload.mapping_not_admitted",
            &format!(
                "the mapping {} is not admitted in this cell",
                request.mapping
            ),
        )
    })?;
    let envelope: ArtifactEnvelope = serde_json::from_value(mapping_json.clone()).map_err(|e| {
        upload_refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "host.error",
            &format!("installed mapping envelope failed to decode: {e}"),
        )
    })?;
    if envelope.kind() != ArtifactKind::Mapping {
        return Err(upload_refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "upload.mapping_not_admitted",
            &format!("artifact {} is not a mapping", request.mapping),
        ));
    }
    let mapping_sha256 = norn_ir::canonical::HashProfile::Norn1
        .hash_json(mapping_json.to_string())
        .map_err(|e| {
            upload_refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                "host.error",
                &format!("mapping digest failed: {e}"),
            )
        })?;
    if let Some(expected) = request.mapping_sha256.as_deref()
        && expected != mapping_sha256
    {
        return Err(upload_refusal(
            StatusCode::CONFLICT,
            "upload.mapping_mismatch",
            "admitted mapping digest does not match requested mappingSha256 pin",
        ));
    }
    let doc: MappingDocument = serde_json::from_value(
        serde_json::to_value(envelope.payload.to_json_value()).map_err(|e| {
            upload_refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                "host.error",
                &format!("mapping payload encode: {e}"),
            )
        })?,
    )
    .map_err(|e| {
        upload_refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "upload.mapping_not_admitted",
            &format!("installed mapping payload is invalid: {e}"),
        )
    })?;
    let MappingDocument::SourceRecord(mapping_ir) = doc else {
        return Err(upload_refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "upload.mapping_not_admitted",
            "law interpretation artifacts cannot ingest source rows",
        ));
    };
    Ok((mapping_ir, mapping_sha256))
}

fn resolve_pinned_target<E: SqlEngine>(
    host: &DevHost<E>,
    request: &PinnedIngestRequest,
) -> Result<PinnedTarget, Refusal> {
    let (mapping_ir, mapping_sha256) = decode_admitted_mapping(host, request)?;
    let schema = load_pinned_source_schema(host, &mapping_ir)?;
    let source_system = request
        .source
        .clone()
        .unwrap_or_else(|| schema.source.system.clone());
    let connector_instance = request
        .connector_instance
        .clone()
        .unwrap_or_else(|| schema.source.instance.clone());
    if source_system == REPORT_SOURCE
        || request.mapping == REPORT_MAPPING
        || connector_instance == CELL_INSTANCE
    {
        return Err(upload_refusal(
            StatusCode::FORBIDDEN,
            refusal_codes::AUTHZ_DENIED,
            "the cell's own records are written by the cell, never loaded",
        ));
    }
    let field_types = schema
        .fields
        .into_iter()
        .map(|field| ((field.dataset, field.name), field.type_candidate.normalized))
        .collect();
    Ok(PinnedTarget {
        mapping_id: request.mapping.clone(),
        mapping_sha256,
        source_system,
        connector_instance,
        field_types,
    })
}

fn load_pinned_source_schema<E: SqlEngine>(
    host: &DevHost<E>,
    mapping_ir: &MappingIr,
) -> Result<SourceSchemaIr, Refusal> {
    let schema_id = &mapping_ir.source.schema_id;
    let schema_json = host.installed_artifact(schema_id)?.ok_or_else(|| {
        upload_refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "upload.mapping_not_admitted",
            &format!("pinned source schema {schema_id} is not admitted in this cell"),
        )
    })?;
    let envelope: ArtifactEnvelope = serde_json::from_value(schema_json).map_err(|e| {
        upload_refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "host.error",
            &format!("installed source schema envelope failed to decode: {e}"),
        )
    })?;
    serde_json::from_value(
        serde_json::to_value(envelope.payload.to_json_value()).map_err(|e| {
            upload_refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                "host.error",
                &format!("source schema encode: {e}"),
            )
        })?,
    )
    .map_err(|e| {
        upload_refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "upload.mapping_not_admitted",
            &format!("pinned source schema {schema_id} is invalid: {e}"),
        )
    })
}

fn coerce_csv_cell(cell: Option<&str>, kind: Option<NormalizedType>) -> RuntimeValue {
    let Some(text) = cell else {
        return RuntimeValue::Null;
    };
    match kind {
        Some(NormalizedType::Integer | NormalizedType::Decimal) => {
            let plain = text
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.'));
            if plain && let Ok(decimal) = norn_ir::Decimal::parse(text) {
                RuntimeValue::Number(decimal)
            } else {
                RuntimeValue::String(text.to_owned())
            }
        }
        Some(NormalizedType::Boolean) => {
            if text.eq_ignore_ascii_case("true") {
                RuntimeValue::Bool(true)
            } else if text.eq_ignore_ascii_case("false") {
                RuntimeValue::Bool(false)
            } else {
                RuntimeValue::String(text.to_owned())
            }
        }
        None
        | Some(
            NormalizedType::String
            | NormalizedType::Text
            | NormalizedType::Date
            | NormalizedType::Datetime
            | NormalizedType::Time
            | NormalizedType::Duration
            | NormalizedType::Json
            | NormalizedType::Binary
            | NormalizedType::Reference
            | NormalizedType::Unknown,
        ) => RuntimeValue::String(text.to_owned()),
    }
}

fn decode_csv_rows(
    text: &str,
    request: &PinnedIngestRequest,
    target: &PinnedTarget,
    uri: &str,
    default_version: &str,
) -> Result<Vec<Row>, String> {
    let dataset = request
        .dataset
        .as_deref()
        .filter(|d| !d.trim().is_empty())
        .ok_or("CSV ingest requires \"dataset\" matching the admitted mapping's source schema")?;
    let table = parse_csv(text)?;
    let id_index = match request.id_column.as_deref() {
        Some(wanted) => Some(
            table
                .columns
                .iter()
                .position(|c| c.name == wanted || c.id == wanted)
                .ok_or_else(|| format!("no column {wanted} in CSV header"))?,
        ),
        None => table
            .columns
            .iter()
            .position(|c| c.name == "id" || c.id == "id")
            .or_else(|| {
                table
                    .columns
                    .iter()
                    .position(|c| c.name == "name" || c.id == "name")
            }),
    };
    let mut resolved_cols = Vec::with_capacity(table.columns.len());
    let mut seen_fields = BTreeSet::new();
    for col in &table.columns {
        let field_name = if target
            .field_types
            .contains_key(&(dataset.to_owned(), col.name.clone()))
        {
            &col.name
        } else {
            &col.id
        };
        if !seen_fields.insert(field_name.as_str()) {
            return Err(format!(
                "duplicate CSV column resolving to field `{field_name}`"
            ));
        }
        let kind = target
            .field_types
            .get(&(dataset.to_owned(), field_name.clone()))
            .copied();
        resolved_cols.push((field_name.as_str(), kind));
    }
    let mut rows = Vec::with_capacity(table.rows.len());
    for (idx, cells) in table.rows.iter().enumerate() {
        let row_num = idx.saturating_add(1);
        let fallback_id = format!("{uri}#row={row_num}");
        let source_id = id_index
            .and_then(|i| cells.get(i))
            .and_then(Option::as_ref)
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or(fallback_id);
        let mut payload = BTreeMap::new();
        for (&(field_name, kind), cell) in resolved_cols.iter().zip(cells.iter()) {
            payload.insert(
                field_name.to_owned(),
                coerce_csv_cell(cell.as_deref(), kind),
            );
        }
        rows.push(Row {
            dataset: dataset.to_owned(),
            source_id,
            version: default_version.to_owned(),
            payload: RuntimeValue::Object(payload),
        });
    }
    Ok(rows)
}

fn decode_json_record(
    dataset: String,
    record: &Value,
    version: String,
    fallback_id: String,
) -> Result<Row, String> {
    let source_id = record
        .get("id")
        .or_else(|| record.get("name"))
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map_or(fallback_id, str::to_owned);
    let payload =
        RuntimeValue::from_json_text(record.to_string()).map_err(|error| error.to_string())?;
    Ok(Row {
        dataset,
        source_id,
        version,
        payload,
    })
}

fn json_source_version(value: &Value) -> Option<String> {
    value
        .get("sourceVersion")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn decode_json_rows(
    text: &str,
    request: &PinnedIngestRequest,
    uri: &str,
    default_version: &str,
) -> Result<Vec<Row>, String> {
    let document: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    if let Some(array) = document.as_array() {
        let dataset = request
            .dataset
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .ok_or("JSON array ingest requires \"dataset\"")?;
        return array
            .iter()
            .enumerate()
            .map(|(idx, record)| {
                decode_json_record(
                    dataset.to_owned(),
                    record,
                    default_version.to_owned(),
                    format!("{uri}#row={}", idx.saturating_add(1)),
                )
            })
            .collect();
    }
    let snapshot = document
        .get("snapshot")
        .and_then(Value::as_array)
        .ok_or("JSON upload must be an array of records or carry \"snapshot\" rows")?;
    let mut rows = Vec::with_capacity(snapshot.len());
    let mut any_explicit_version = false;
    for (idx, item) in snapshot.iter().enumerate() {
        let dataset = item
            .get("dataset")
            .and_then(Value::as_str)
            .or(request.dataset.as_deref())
            .ok_or_else(|| format!("snapshot row {idx} has no \"dataset\""))?;
        let record = item
            .get("record")
            .ok_or_else(|| format!("snapshot row {idx} has no \"record\""))?;
        let explicit = json_source_version(item);
        if explicit.is_some() {
            any_explicit_version = true;
        }
        rows.push(decode_json_record(
            dataset.to_owned(),
            record,
            explicit.unwrap_or_else(|| default_version.to_owned()),
            format!("{uri}#row={}", idx.saturating_add(1)),
        )?);
    }
    if let Some(changes) = document.get("incremental") {
        append_json_incremental(
            changes,
            request,
            uri,
            default_version,
            any_explicit_version,
            &mut rows,
        )?;
    }
    Ok(rows)
}

fn append_json_incremental(
    changes: &Value,
    request: &PinnedIngestRequest,
    uri: &str,
    default_version: &str,
    any_explicit_version: bool,
    rows: &mut Vec<Row>,
) -> Result<(), String> {
    let changes = changes
        .as_array()
        .ok_or("\"incremental\" must be a list of changes")?;
    let versioned = any_explicit_version
        || changes
            .iter()
            .any(|change| json_source_version(change).is_some());
    for (idx, change) in changes.iter().enumerate() {
        let operation = change.get("operation").and_then(Value::as_str);
        if operation != Some("upsert") {
            return Err(format!(
                "incremental row {idx}: operation {} does not load; upload ingest carries upserts only",
                operation.unwrap_or("(none)")
            ));
        }
        let sequence = change
            .get("sequence")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("incremental row {idx} has no \"sequence\""))?;
        let dataset = change
            .get("dataset")
            .and_then(Value::as_str)
            .or(request.dataset.as_deref())
            .ok_or_else(|| format!("incremental row {idx} has no \"dataset\""))?;
        let record = change
            .get("record")
            .ok_or_else(|| format!("incremental row {idx} has no \"record\""))?;
        let version = match json_source_version(change) {
            Some(version) => version,
            None if versioned => {
                return Err(format!(
                    "incremental row {idx} has no \"sourceVersion\" while other rows carry one"
                ));
            }
            None => format!("{default_version}+{sequence:020}"),
        };
        rows.push(decode_json_record(
            dataset.to_owned(),
            record,
            version,
            format!("{uri}#inc={sequence}"),
        )?);
    }
    Ok(())
}

fn decode_upload_rows(
    body: &[u8],
    request: &PinnedIngestRequest,
    target: &PinnedTarget,
    uri: &str,
    sha256: &str,
    max_rows: usize,
) -> Result<Vec<Row>, Refusal> {
    let Ok(text) = std::str::from_utf8(body) else {
        return Err(upload_refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "upload.invalid_utf8",
            "uploaded export must be UTF-8",
        ));
    };
    let default_version = request
        .source_version
        .clone()
        .unwrap_or_else(|| format!("sha256:{sha256}"));
    let trimmed = text.trim_start();
    let decoded_rows = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        decode_json_rows(trimmed, request, uri, &default_version)
    } else {
        decode_csv_rows(text, request, target, uri, &default_version)
    }
    .map_err(|reason| {
        upload_refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "upload.invalid_payload",
            &reason,
        )
    })?;
    if decoded_rows.is_empty() {
        return Err(upload_refusal(
            StatusCode::BAD_REQUEST,
            "upload.empty",
            "an upload ingest carries at least one row",
        ));
    }
    if decoded_rows.len() > max_rows {
        return Err(upload_refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            "observations.too_large",
            &format!(
                "an upload ingest carries at most {max_rows} rows (this one: {}); split into smaller exports",
                decoded_rows.len()
            ),
        ));
    }
    Ok(decoded_rows)
}

/// Verify retained upload bytes against their recorded digest and ingest them
/// through an already-admitted pinned mapping without mutating definitions.
pub fn ingest_pinned_upload<E: SqlEngine>(
    host: &DevHost<E>,
    ctx: &PinnedUploadContext<'_>,
    request: &PinnedIngestRequest,
    body: &[u8],
    sha256: &str,
) -> Result<PinnedIngestReceipt, Refusal> {
    if ctx.recorded_sha256 != sha256
        || request
            .sha256
            .as_deref()
            .is_some_and(|expected| expected != ctx.recorded_sha256)
        || sha256_hex(body) != sha256
    {
        return Err(upload_refusal(
            StatusCode::CONFLICT,
            "upload.changed",
            "the object changed since it was completed or does not match expected sha256",
        ));
    }
    let target = resolve_pinned_target(host, request)?;
    let decoded_rows = decode_upload_rows(body, request, &target, ctx.uri, sha256, ctx.max_rows)?;

    let profile = PullProfile {
        source: target.source_system.clone(),
        pipeline: format!(
            "norn-upload-ingest/1+sha256.{sha256}+upload.{}",
            ctx.upload_id
        ),
        feeds: Vec::new(),
        token: None,
    };
    let captured_at = rfc3339(ctx.now_ms);
    let recorded_at = norn_ir::provenance::UtcTimestamp(captured_at.clone());
    let mut batch: Vec<(Observed<RuntimeValue>, MappingInput)> =
        Vec::with_capacity(decoded_rows.len());
    for row in &decoded_rows {
        let raw = observation(&profile, row, ctx.now_ms).map_err(|reason| {
            upload_refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "upload.invalid_payload",
                &reason,
            )
        })?;
        batch.push((
            raw,
            MappingInput {
                mapping: target.mapping_id.clone(),
                dataset: row.dataset.clone(),
                connector_instance: target.connector_instance.clone(),
                partition: ctx.uri.to_owned(),
                recorded_at: recorded_at.clone(),
            },
        ));
    }

    let report = host.ingest_within(&batch, ctx.budget)?;
    let summary = summarize_ingest_outcomes(&report.outcomes, &batch);
    let rows_read = u64::try_from(report.outcomes.len()).unwrap_or(u64::MAX);
    let connection = format!("upload.ingest.{}", target.mapping_id);
    report_upload(
        host,
        &UploadRun {
            id: &connection,
            label: ctx.file_name,
            uri: ctx.uri,
            sha256,
            mapping: &target.mapping_id,
            actor: ctx.actor,
            started_ms: ctx.started_ms,
            ended_ms: ctx.now_ms,
            counts: (rows_read, summary.landed, summary.quarantined),
            reasons: summary.reasons.clone(),
        },
    );
    Ok(PinnedIngestReceipt {
        upload_id: ctx.upload_id.to_owned(),
        uri: ctx.uri.to_owned(),
        sha256: sha256.to_owned(),
        source: target.source_system,
        mapping: target.mapping_id,
        mapping_sha256: target.mapping_sha256,
        captured_at,
        rows: rows_read,
        landed: summary.landed,
        already_landed: summary.already,
        quarantined: summary.quarantined,
        quarantine_reasons: summary.reasons,
        quarantine: summary.explained,
        pages: report.pages,
        commits: report.commits,
        next: report.next,
    })
}
