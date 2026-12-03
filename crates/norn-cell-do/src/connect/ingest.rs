//! Verified byte-upload intake into an already-admitted pinned typed mapping
//! (`POST /v1/uploads/{id}:ingest`).
//!
//! Unlike `:define` / `:load` (which generate and install ad-hoc definitions for
//! a CSV) and `/v1/observations:load` (which replays deterministic inline JSON
//! fixtures under `recorded.rs`'s fixed fixture clock), `:ingest`:
//! - reads verified bytes from an already `:complete`d, scope-owned upload
//!   (`UPLOAD-ID-1`, `UPLOAD-SCOPE-1`, `UPLOAD-RECORD-1`, `UPLOAD-DIGEST-1`);
//! - verifies the bytes match both the recorded `source.Upload` digest and any
//!   caller-supplied `sha256` expectation before decoding a single row;
//! - pins intake strictly to an already-admitted `Mapping` artifact (and
//!   optional `mappingSha256` content-hash pin) without mutating definitions;
//! - captures observations with the host's real clock (`now_ms`) and immutable,
//!   engine-bound provenance (verified URI partition, byte digest, upload id,
//!   and monotonic source version); and
//! - lands eligible rows via `OBS-PAGE-1` while quarantining invalid rows with
//!   `MAP-EXPLAIN-1` diagnostics so bad rows never poison eligible reads.

use std::collections::BTreeMap;

use norn_api::host::DevHost;
use norn_api::pull::{PullProfile, Row, observation};
use norn_api::refusal::Refusal;
use norn_api::sources::{
    CELL_INSTANCE, REPORT_MAPPING, REPORT_SOURCE, UploadRun, report_upload, rfc3339,
};
use norn_api::uploads;
use norn_cell::engine::SqlEngine;
use norn_cell::mapping_bundle::MappingInput;
use norn_ir::mapping::{MappingDocument, MappingIr};
use norn_ir::source_schema::{NormalizedType, SourceSchemaIr};
use norn_ir::{ArtifactEnvelope, ArtifactKind, RuntimeValue};
use norn_kernel::Observed;
use serde::Deserialize;
use serde_json::{Value, json};

use super::held::Upload;
use super::{json_response, refused};
use crate::server::Response;

/// What one load may carry (INGEST-BATCH-1): its rows, and, on a host that
/// runs a load inside one bounded call, a work budget charged for every row
/// captured and every commit the cell actually attempts. A load that reaches
/// the budget stops at a page boundary and answers `next`, the row the
/// caller resumes from.
pub(super) struct LoadBound {
    /// The most rows one load carries.
    pub(super) rows: usize,
    /// The work one load may take; `None` when the host releases the cell
    /// between commits and serves reads in between (INGEST-YIELD-1), so a
    /// load's length never holds a read.
    pub(super) budget: Option<norn_api::host::WorkBudget>,
}

/// A hosted cell runs a load inside one cell call: a commit costs about
/// 0.8 s and a row about 0.1 s there, so a load stops at the work of 100
/// rows and 8 commits (about 16 s), however the cell splits its pages.
pub(super) const HOSTED_LOAD: LoadBound = LoadBound {
    rows: 100,
    budget: Some(norn_api::host::WorkBudget {
        row_ms: 100,
        commit_ms: 800,
        total_ms: 100 * 100 + 8 * 800,
    }),
};

/// The dev host commits a page at a time and serves waiting reads between
/// commits, so one load carries up to one OBS-PAGE-1 page bound of rows.
pub(super) const DEV_LOAD: LoadBound = LoadBound {
    rows: norn_cell::mapping_page::MAX_PAGE_RECORDS,
    budget: None,
};

struct OutcomeSummary {
    landed: u64,
    already: u64,
    quarantined: u64,
    reasons: BTreeMap<String, u64>,
    explained: Vec<Value>,
}

fn summarize_outcomes(
    outcomes: &[norn_api::host::Ingested],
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

/// `POST /v1/observations:load`: rows of a recorded export, captured and
/// mapped through the cell's admitted mappings exactly as a source sync's
/// rows are (OBS-PAGE-1). Scoped to deterministic fixture replay.
pub(super) fn load_observations<E: SqlEngine>(
    host: &DevHost<E>,
    body: &str,
    bound: &LoadBound,
) -> Response {
    let answer = |refusal: &Refusal| crate::incident::respond(refusal.clone());
    let recorded = match serde_json::from_str::<Value>(body)
        .map_err(|error| error.to_string())
        .and_then(|document| crate::recorded::Recorded::parse(&document))
    {
        Ok(recorded) => recorded,
        Err(error) => return answer(&Refusal::invalid(error)),
    };
    if recorded.rows.is_empty() {
        return answer(&Refusal::invalid("a load carries at least one row"));
    }
    if recorded.source == REPORT_SOURCE
        || recorded.mapping == REPORT_MAPPING
        || recorded.instance == CELL_INSTANCE
    {
        return refused(
            403,
            norn_api::refusal::codes::AUTHZ_DENIED,
            "the cell's own records are written by the cell, never loaded",
        );
    }
    match host.installed_artifact(&recorded.mapping) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return answer(&Refusal::invalid(format!(
                "the mapping {} is not admitted in this cell",
                recorded.mapping
            )));
        }
        Err(refusal) => return answer(&refusal),
    }
    let rows = match recorded.observations() {
        Ok(rows) => rows,
        Err(error) => return answer(&Refusal::invalid(error)),
    };
    if rows.len() > bound.rows {
        return refused(
            413,
            "observations.too_large",
            &format!(
                "a load carries at most {} rows (this one: {}); send it in smaller slices",
                bound.rows,
                rows.len()
            ),
        );
    }
    let report = match host.ingest_within(&rows, bound.budget) {
        Ok(report) => report,
        Err(refusal) => return answer(&refusal),
    };
    let summary = summarize_outcomes(&report.outcomes, &rows);
    json_response(
        200,
        &json!({
            "source": recorded.source, "mapping": recorded.mapping, "rows": report.outcomes.len(),
            "landed": summary.landed, "alreadyLanded": summary.already,
            "quarantined": summary.quarantined, "quarantineReasons": summary.reasons,
            "quarantine": summary.explained, "pages": report.pages, "commits": report.commits,
            "next": report.next,
        }),
    )
}

/// Request body for `POST /v1/uploads/{id}:ingest`.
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

struct PinnedTarget {
    mapping_id: String,
    mapping_sha256: String,
    source_system: String,
    connector_instance: String,
    field_types: BTreeMap<(String, String), NormalizedType>,
}

fn resolve_pinned_target<E: SqlEngine>(
    host: &DevHost<E>,
    request: &PinnedIngestRequest,
) -> Result<PinnedTarget, Response> {
    let mapping_json = match host.installed_artifact(&request.mapping) {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Err(refused(
                422,
                "upload.mapping_not_admitted",
                &format!(
                    "the mapping {} is not admitted in this cell",
                    request.mapping
                ),
            ));
        }
        Err(refusal) => return Err(crate::incident::respond(refusal)),
    };
    let envelope: ArtifactEnvelope = serde_json::from_value(mapping_json.clone()).map_err(|e| {
        refused(
            500,
            "host.error",
            &format!("installed mapping envelope failed to decode: {e}"),
        )
    })?;
    if envelope.kind() != ArtifactKind::Mapping {
        return Err(refused(
            422,
            "upload.mapping_not_admitted",
            &format!("artifact {} is not a mapping", request.mapping),
        ));
    }
    let mapping_sha256 = norn_ir::canonical::HashProfile::Norn1
        .hash_json(mapping_json.to_string())
        .map_err(|e| refused(500, "host.error", &format!("mapping digest failed: {e}")))?;
    if let Some(expected) = request.mapping_sha256.as_deref()
        && expected != mapping_sha256
    {
        return Err(refused(
            409,
            "upload.mapping_mismatch",
            "admitted mapping digest does not match requested mappingSha256 pin",
        ));
    }
    let doc: MappingDocument = serde_json::from_value(
        serde_json::to_value(envelope.payload.to_json_value())
            .map_err(|e| refused(500, "host.error", &format!("mapping payload encode: {e}")))?,
    )
    .map_err(|e| {
        refused(
            422,
            "upload.mapping_not_admitted",
            &format!("installed mapping payload is invalid: {e}"),
        )
    })?;
    let MappingDocument::SourceRecord(mapping_ir): MappingDocument = doc else {
        return Err(refused(
            422,
            "upload.mapping_not_admitted",
            "law interpretation artifacts cannot ingest source rows",
        ));
    };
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
        return Err(refused(
            403,
            norn_api::refusal::codes::AUTHZ_DENIED,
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
) -> Result<SourceSchemaIr, Response> {
    let schema_id = &mapping_ir.source.schema_id;
    let schema_json = match host.installed_artifact(schema_id) {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Err(refused(
                422,
                "upload.mapping_not_admitted",
                &format!("pinned source schema {schema_id} is not admitted in this cell"),
            ));
        }
        Err(refusal) => return Err(crate::incident::respond(refusal)),
    };
    let envelope: ArtifactEnvelope = serde_json::from_value(schema_json).map_err(|e| {
        refused(
            500,
            "host.error",
            &format!("installed source schema envelope failed to decode: {e}"),
        )
    })?;
    serde_json::from_value(
        serde_json::to_value(envelope.payload.to_json_value())
            .map_err(|e| refused(500, "host.error", &format!("source schema encode: {e}")))?,
    )
    .map_err(|e| {
        refused(
            422,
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
        _ => RuntimeValue::String(text.to_owned()),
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
    let table = uploads::parse_csv(text)?;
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
        for (col, cell) in table.columns.iter().zip(cells.iter()) {
            let field_name = if target
                .field_types
                .contains_key(&(dataset.to_owned(), col.name.clone()))
            {
                &col.name
            } else {
                &col.id
            };
            let kind = target
                .field_types
                .get(&(dataset.to_owned(), field_name.clone()))
                .copied();
            payload.insert(field_name.clone(), coerce_csv_cell(cell.as_deref(), kind));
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
    let source_version = |value: &Value| {
        value
            .get("sourceVersion")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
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
        let explicit = source_version(item);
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
        let changes = changes
            .as_array()
            .ok_or("\"incremental\" must be a list of changes")?;
        let versioned = any_explicit_version
            || changes
                .iter()
                .any(|change| source_version(change).is_some());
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
            let version = match source_version(change) {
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
    }
    Ok(rows)
}

#[allow(
    clippy::too_many_arguments,
    reason = "one verified upload-ingest continuation's whole context"
)]
pub(super) fn ingest_verified<E: SqlEngine>(
    host: &DevHost<E>,
    upload_id: &str,
    upload: &Upload,
    request: &PinnedIngestRequest,
    actor: &str,
    body: &[u8],
    sha256: &str,
    (started_ms, now_ms): (u64, u64),
) -> Response {
    match &upload.completed {
        Some((recorded, _, _))
            if recorded == sha256
                && request
                    .sha256
                    .as_deref()
                    .is_none_or(|expected| expected == recorded) => {}
        Some(_) => {
            return refused(
                409,
                "upload.changed",
                "the object changed since it was completed or does not match expected sha256",
            );
        }
        None => return refused(409, "upload.not_completed", "complete the upload first"),
    }
    let target = match resolve_pinned_target(host, request) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let text = match std::str::from_utf8(body) {
        Ok(text) => text,
        Err(_) => return refused(422, "upload.invalid_utf8", "uploaded export must be UTF-8"),
    };
    let default_version = request
        .source_version
        .clone()
        .unwrap_or_else(|| format!("sha256:{sha256}"));
    let trimmed = text.trim_start();
    let decoded_rows = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        decode_json_rows(trimmed, request, &upload.uri, &default_version)
    } else {
        decode_csv_rows(text, request, &target, &upload.uri, &default_version)
    };
    let decoded_rows = match decoded_rows {
        Ok(rows) => rows,
        Err(reason) => return refused(422, "upload.invalid_payload", &reason),
    };
    if decoded_rows.is_empty() {
        return refused(
            400,
            "upload.empty",
            "an upload ingest carries at least one row",
        );
    }
    if decoded_rows.len() > HOSTED_LOAD.rows {
        return refused(
            413,
            "observations.too_large",
            &format!(
                "an upload ingest carries at most {} rows (this one: {}); split into smaller exports",
                HOSTED_LOAD.rows,
                decoded_rows.len()
            ),
        );
    }

    let profile = PullProfile {
        source: target.source_system.clone(),
        pipeline: format!("norn-upload-ingest/1+sha256.{sha256}+upload.{upload_id}"),
        feeds: Vec::new(),
        token: None,
    };
    let captured_at = rfc3339(now_ms);
    let recorded_at = norn_ir::provenance::UtcTimestamp(captured_at.clone());
    let mut batch: Vec<(Observed<RuntimeValue>, MappingInput)> =
        Vec::with_capacity(decoded_rows.len());
    for row in &decoded_rows {
        let raw = match observation(&profile, row, now_ms) {
            Ok(raw) => raw,
            Err(reason) => return refused(422, "upload.invalid_payload", &reason),
        };
        batch.push((
            raw,
            MappingInput {
                mapping: target.mapping_id.clone(),
                dataset: row.dataset.clone(),
                connector_instance: target.connector_instance.clone(),
                partition: upload.uri.clone(),
                recorded_at: recorded_at.clone(),
            },
        ));
    }

    let report = match host.ingest_within(&batch, HOSTED_LOAD.budget) {
        Ok(report) => report,
        Err(refusal) => return crate::incident::respond(refusal),
    };
    let summary = summarize_outcomes(&report.outcomes, &batch);
    let rows_read = u64::try_from(report.outcomes.len()).unwrap_or(u64::MAX);
    let connection = format!("upload.ingest.{}", target.mapping_id);
    report_upload(
        host,
        &UploadRun {
            id: &connection,
            label: &upload.file_name,
            uri: &upload.uri,
            sha256,
            mapping: &target.mapping_id,
            actor,
            started_ms,
            ended_ms: now_ms,
            counts: (rows_read, summary.landed, summary.quarantined),
            reasons: summary.reasons.clone(),
        },
    );
    json_response(
        200,
        &json!({
            "uploadId": upload_id,
            "uri": upload.uri,
            "sha256": sha256,
            "source": target.source_system,
            "mapping": target.mapping_id,
            "mappingSha256": target.mapping_sha256,
            "capturedAt": captured_at,
            "rows": rows_read,
            "landed": summary.landed,
            "alreadyLanded": summary.already,
            "quarantined": summary.quarantined,
            "quarantineReasons": summary.reasons,
            "quarantine": summary.explained,
            "pages": report.pages,
            "commits": report.commits,
            "next": report.next,
        }),
    )
}
