//! Governed multi-part artifact staging and atomic activation.
//!
//! Large multi-pack definition bundles can exceed a single HTTP request's
//! payload cap. This module stages parts durably in the cell's SQLite ledger
//! (scoped to `(orgId, environmentId, actor)`), enforces bounded part,
//! aggregate, concurrency, and TTL caps, verifies the reassembled SHA-256
//! digest, and runs the exact governed admission/installation pipeline
//! atomically under the cell's definitions lock.
//!
//! Staging solves transport framing only: it never weakens per-definition
//! (`MAX_PAYLOAD_BYTES`), aggregate (`MAX_STAGE_TOTAL_BYTES`), checker,
//! live-law, memory, or metering caps.

mod bundle;
mod storage;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use http::StatusCode;
use norn_cell::CellError;
use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use utoipa::ToSchema;

use crate::authz::{Operation, read_denied};
use crate::cell_definitions::{ApplyOutcome, DefinitionsApplied, DefinitionsPlan};
use crate::definition_routes::{
    AdmitDefinitionRequest, AdmitDefinitionResponse, DefinitionKinds, InstallDefinitionRequest,
    InstallDefinitionResponse, MAX_PAYLOAD_BYTES, SignoffRequest, admit_definition, authorize,
    install_definition, valid_id,
};
use crate::host::DevHost;
use crate::question_routes::AdHocQuestions;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;
use crate::uploads::sha256_hex;

use bundle::{
    apply_staged_bundle, attach_planned_approvals, build_bundle_candidate, check_riding_approvals,
    resolve_expected_version,
};
use storage::{
    EV_BEGUN, EV_CLOSED, EV_PART, STAGE_ID_PREFIX, StageBeginEvent, StageClosedEvent,
    StagePartEvent, begin_key, bundle_too_large, close_key, closed, count_open_stages, ensure_open,
    load_owned_stage, part_key, part_too_large, reassemble_verified, record_event, status_response,
    sum_uploaded_bytes, valid_sha256_hex,
};

/// Maximum number of parts a single stage may declare.
pub const MAX_STAGE_PARTS: u32 = 512;
/// Maximum raw byte size of any single uploaded part (matches `MAX_PAYLOAD_BYTES`).
pub const MAX_STAGE_PART_BYTES: usize = MAX_PAYLOAD_BYTES;
/// Maximum cumulative byte size of a reassembled staged bundle (16 MiB).
pub const MAX_STAGE_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// Maximum concurrent open (unexpired, unclosed) stages per cell.
pub const MAX_OPEN_STAGES: usize = 16;
/// Default stage TTL in seconds (15 minutes).
pub const DEFAULT_STAGE_TTL_SECONDS: u64 = 900;
/// Maximum stage TTL in seconds (1 hour).
pub const MAX_STAGE_TTL_SECONDS: u64 = 3_600;
/// Maximum canonical JSON byte size of optional stage metadata.
pub const MAX_STAGE_METADATA_BYTES: usize = 4 * 1024;

const STAGE_PREFIX: &str = "/v1/definitions:stage";

/// Stable `stage.*` refusal codes.
pub mod codes {
    /// No stage exists with this id (404).
    pub const NOT_FOUND: &str = "stage.not_found";
    /// The stage's TTL has elapsed (410).
    pub const EXPIRED: &str = "stage.expired";
    /// The stage is already consumed or aborted (409).
    pub const CLOSED: &str = "stage.closed";
    /// One or more declared parts have not been uploaded (409).
    pub const INCOMPLETE: &str = "stage.incomplete";
    /// The reassembled bytes do not match `expectedSha256` (422).
    pub const DIGEST_MISMATCH: &str = "stage.digest_mismatch";
    /// An uploaded part's bytes do not match its declared `sha256` (422).
    pub const PART_DIGEST_MISMATCH: &str = "stage.part_digest_mismatch";
    /// Retrying a part index with different bytes is refused (409).
    pub const PART_CONFLICT: &str = "stage.part_conflict";
    /// A single part exceeds `MAX_STAGE_PART_BYTES` (413).
    pub const PART_TOO_LARGE: &str = "stage.part_too_large";
    /// Declared or cumulative staged bytes exceed `MAX_STAGE_TOTAL_BYTES` (413).
    pub const BUNDLE_TOO_LARGE: &str = "stage.bundle_too_large";
    /// Too many concurrent open stages in this cell (429).
    pub const TOO_MANY_OPEN: &str = "stage.too_many_open";
}

/// Configurable stage bounds; defaults to the host constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageLimits {
    /// Maximum parts per stage.
    pub max_parts: u32,
    /// Maximum bytes per part.
    pub max_part_bytes: usize,
    /// Maximum aggregate bytes per stage.
    pub max_total_bytes: usize,
    /// Maximum concurrent open stages per cell.
    pub max_open_stages: usize,
    /// Default stage TTL in seconds.
    pub default_ttl_seconds: u64,
    /// Maximum stage TTL in seconds.
    pub max_ttl_seconds: u64,
}

impl Default for StageLimits {
    fn default() -> Self {
        Self {
            max_parts: MAX_STAGE_PARTS,
            max_part_bytes: MAX_STAGE_PART_BYTES,
            max_total_bytes: MAX_STAGE_TOTAL_BYTES,
            max_open_stages: MAX_OPEN_STAGES,
            default_ttl_seconds: DEFAULT_STAGE_TTL_SECONDS,
            max_ttl_seconds: MAX_STAGE_TTL_SECONDS,
        }
    }
}

/// Whether a stage carries a whole-pack kernel bundle or a single retained definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum StageMode {
    /// Whole-pack kernel definitions change (`DefinitionsChangeRequest`).
    Bundle,
    /// Single retained definition (`AdmitDefinitionRequest` / `InstallDefinitionRequest`).
    Definition,
}

/// Lifecycle state of a multi-part definition stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum StageStatus {
    /// Accepting parts and eligible for admission or installation.
    Open,
    /// Atomically activated and closed.
    Consumed,
    /// Explicitly abandoned by its owner.
    Aborted,
    /// Past its `expiresAtMs` deadline and closed.
    Expired,
}

fn metadata_schema() -> utoipa::openapi::schema::Object {
    crate::objects::free_form("Optional caller metadata bound to the stage.", false)
}

/// `POST /v1/definitions:stage` request body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BeginStageRequest {
    /// Total parts to upload (`1..=MAX_STAGE_PARTS`).
    pub total_parts: u32,
    /// Lower-case 64-hex SHA-256 of the reassembled UTF-8 payload bytes.
    pub expected_sha256: String,
    /// Absent or `"bundle"` for a whole-pack kernel definitions change;
    /// otherwise a retained definition kind (`dashboard`, `question`, etc.).
    #[serde(default)]
    pub kind: Option<String>,
    /// Retained definition id; required when `kind` names a retained kind.
    #[serde(default)]
    pub id: Option<String>,
    /// Optional bounded caller metadata.
    #[serde(default)]
    #[schema(schema_with = metadata_schema)]
    pub metadata: Option<BTreeMap<String, Value>>,
    /// Stage lifetime in seconds (`1..=MAX_STAGE_TTL_SECONDS`).
    #[serde(default)]
    pub ttl_seconds: Option<u64>,
    /// Optional expected active definitions version (bundle) or revision (retained).
    #[serde(default)]
    pub expected_version: Option<u64>,
    /// Optional declared total reassembled byte length (`1..=MAX_STAGE_TOTAL_BYTES`).
    #[serde(default)]
    pub expected_bytes: Option<u64>,
}

/// `PUT /v1/definitions:stage/{stageId}/parts/{index}` request body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StagePartRequest {
    /// UTF-8 chunk text (mutually exclusive with `dataBase64`).
    #[serde(default)]
    pub data: Option<String>,
    /// Standard base64-encoded chunk bytes (mutually exclusive with `data`).
    #[serde(default)]
    pub data_base64: Option<String>,
    /// Optional lower-case 64-hex SHA-256 of this part's decoded bytes.
    #[serde(default)]
    pub sha256: Option<String>,
}

/// `POST /v1/definitions:stage/{stageId}:install` request body (all fields optional).
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StageInstallRequest {
    /// Expected active definitions version (bundle) or current revision (retained).
    #[serde(default)]
    pub expected_version: Option<u64>,
    /// Optional sign-off for retained definitions that require it.
    #[serde(default)]
    pub signoff: Option<SignoffRequest>,
}

/// Current durable state of a multi-part definition stage.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StageStatusResponse {
    /// Unique stage identifier.
    pub stage_id: String,
    /// Current lifecycle status.
    pub status: StageStatus,
    /// Target admission mode.
    pub mode: StageMode,
    /// Total declared parts.
    pub total_parts: u32,
    /// Sorted indices of parts durably stored so far.
    pub uploaded_parts: Vec<u32>,
    /// Number of uploaded parts.
    pub uploaded_count: u32,
    /// Expected lower-case hex SHA-256 of the reassembled bytes.
    pub expected_sha256: String,
    /// Optional target kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Optional retained definition id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional pinned expected version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u64>,
    /// Optional declared aggregate byte length.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_bytes: Option<u64>,
    /// Optional caller metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(schema_with = metadata_schema)]
    pub metadata: Option<BTreeMap<String, Value>>,
    /// Host timestamp when the stage opened, in Unix milliseconds.
    pub created_at_ms: u64,
    /// Host timestamp when the stage expires, in Unix milliseconds.
    pub expires_at_ms: u64,
    /// Definitions version produced when consumed, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consumed_definitions_version: Option<u64>,
}

/// Response from uploading one part.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StagePartResponse {
    /// Stage identifier.
    pub stage_id: String,
    /// Zero-based part index.
    pub index: u32,
    /// Decoded byte length of this part.
    pub bytes: u64,
    /// Lower-case hex SHA-256 of this part's decoded bytes.
    pub sha256: String,
    /// Total parts uploaded for this stage so far.
    pub uploaded_count: u32,
    /// Declared total parts.
    pub total_parts: u32,
    /// True when this request replayed an identical already-stored part.
    pub duplicate: bool,
}

/// Response from `POST /v1/definitions:stage/{stageId}:admit`.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StageAdmitResponse {
    /// Stage identifier.
    pub stage_id: String,
    /// Admission mode.
    pub mode: StageMode,
    /// Whether admission succeeded with no error diagnostics.
    pub admitted: bool,
    /// Verified SHA-256 digest of the reassembled bytes.
    pub sha256: String,
    /// Reassembled byte length.
    pub bytes: u64,
    /// Whole-pack plan when `mode == bundle`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<DefinitionsPlan>,
    /// Retained admission decision when `mode == definition`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition: Option<AdmitDefinitionResponse>,
}

/// Response from `POST /v1/definitions:stage/{stageId}:install`.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StageInstallResponse {
    /// Stage identifier.
    pub stage_id: String,
    /// Activation mode.
    pub mode: StageMode,
    /// Whether a new version or revision was installed.
    pub installed: bool,
    /// Verified SHA-256 digest of the reassembled bytes.
    pub sha256: String,
    /// Reassembled byte length.
    pub bytes: u64,
    /// Applied kernel definitions when `mode == bundle`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied: Option<DefinitionsApplied>,
    /// Installed retained definition when `mode == definition`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition: Option<InstallDefinitionResponse>,
}

/// Parsed HTTP path for `/v1/definitions:stage*` endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageRoute<'p> {
    /// `POST /v1/definitions:stage`
    Begin,
    /// `PUT /v1/definitions:stage/{stageId}/parts/{index}`
    Part(&'p str, &'p str),
    /// `GET /v1/definitions:stage/{stageId}`
    Get(&'p str),
    /// `DELETE /v1/definitions:stage/{stageId}:abort`
    Abort(&'p str),
    /// `POST /v1/definitions:stage/{stageId}:admit`
    Admit(&'p str),
    /// `POST /v1/definitions:stage/{stageId}:install`
    Install(&'p str),
}

/// Parse a request path into a [`StageRoute`], if it names one.
#[must_use]
pub fn parse_stage_route(path: &str) -> Option<StageRoute<'_>> {
    if path == STAGE_PREFIX {
        return Some(StageRoute::Begin);
    }
    let rest = path.strip_prefix("/v1/definitions:stage/")?;
    if rest.is_empty() {
        return None;
    }
    if let Some((stage_id, index)) = rest.split_once("/parts/") {
        if !stage_id.is_empty()
            && !stage_id.contains('/')
            && !index.is_empty()
            && !index.contains('/')
        {
            return Some(StageRoute::Part(stage_id, index));
        }
        return None;
    }
    if rest.contains('/') {
        return None;
    }
    if let Some(stage_id) = rest.strip_suffix(":abort") {
        return (!stage_id.is_empty()).then_some(StageRoute::Abort(stage_id));
    }
    if let Some(stage_id) = rest.strip_suffix(":admit") {
        return (!stage_id.is_empty()).then_some(StageRoute::Admit(stage_id));
    }
    if let Some(stage_id) = rest.strip_suffix(":install") {
        return (!stage_id.is_empty()).then_some(StageRoute::Install(stage_id));
    }
    (!rest.contains(':')).then_some(StageRoute::Get(rest))
}

fn validate_begin_request(
    request: &BeginStageRequest,
    limits: StageLimits,
) -> Result<(StageMode, u64), Refusal> {
    if request.total_parts == 0 || request.total_parts > limits.max_parts {
        return Err(Refusal::invalid(format!(
            "totalParts must be between 1 and {}",
            limits.max_parts
        )));
    }
    if !valid_sha256_hex(&request.expected_sha256) {
        return Err(Refusal::invalid(
            "expectedSha256 must be 64 lower-case hex characters",
        ));
    }
    let ttl_seconds = request.ttl_seconds.unwrap_or(limits.default_ttl_seconds);
    if ttl_seconds == 0 || ttl_seconds > limits.max_ttl_seconds {
        return Err(Refusal::invalid(format!(
            "ttlSeconds must be between 1 and {}",
            limits.max_ttl_seconds
        )));
    }
    if let Some(expected_bytes) = request.expected_bytes {
        if expected_bytes == 0 {
            return Err(Refusal::invalid("expectedBytes must be at least 1"));
        }
        let max_u64 = u64::try_from(limits.max_total_bytes).unwrap_or(u64::MAX);
        if expected_bytes > max_u64 {
            return Err(bundle_too_large(limits.max_total_bytes));
        }
    }
    let mode = match request.kind.as_deref() {
        None | Some("bundle") => {
            if request.id.is_some() {
                return Err(Refusal::invalid(
                    "id is only permitted when staging a single retained definition kind",
                ));
            }
            StageMode::Bundle
        }
        Some(_) => {
            let Some(id) = request.id.as_deref() else {
                return Err(Refusal::invalid(
                    "id is required when staging a retained definition kind",
                ));
            };
            if !valid_id(id) {
                return Err(Refusal::invalid("the definition id is invalid"));
            }
            StageMode::Definition
        }
    };
    if let Some(metadata) = request.metadata.as_ref() {
        let encoded = serde_json::to_string(metadata).map_err(Refusal::host)?;
        if encoded.len() > MAX_STAGE_METADATA_BYTES {
            return Err(Refusal::invalid(format!(
                "metadata must be at most {MAX_STAGE_METADATA_BYTES} bytes"
            )));
        }
    }
    Ok((mode, ttl_seconds))
}

/// `POST /v1/definitions:stage`: open a bounded, scoped, durable multi-part stage.
#[utoipa::path(post, path = "/v1/definitions:stage", operation_id = "begin_definition_stage", params(ScopeQuery), request_body = BeginStageRequest, responses((status = 200, description = "The opened stage.", body = StageStatusResponse), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 413, description = "The request was refused: aggregate bundle cap exceeded.", body = Refusal), (status = 429, description = "The request was refused: too many concurrent open stages.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn begin_stage<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &BeginStageRequest,
    now_ms: u64,
) -> Result<StageStatusResponse, Refusal> {
    begin_stage_with_limits(host, scope, actor, request, now_ms, StageLimits::default())
}

/// [`begin_stage`] with explicit [`StageLimits`].
pub fn begin_stage_with_limits<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &BeginStageRequest,
    now_ms: u64,
    limits: StageLimits,
) -> Result<StageStatusResponse, Refusal> {
    authorize(host, scope, actor, Operation::WriteDefinitions)?;
    let actor = actor.ok_or_else(read_denied)?;
    let (mode, ttl_seconds) = validate_begin_request(request, limits)?;
    let (open_count, last_seq) = count_open_stages(host, now_ms)?;
    if open_count >= limits.max_open_stages {
        return Err(Refusal::new(
            StatusCode::TOO_MANY_REQUESTS,
            codes::TOO_MANY_OPEN,
            "too many concurrent open definition stages",
            format!(
                "at most {} open stages may exist at once; abort or finish an existing stage",
                limits.max_open_stages
            ),
        ));
    }
    let seed = format!(
        "{}:{}:{actor}:{now_ms}:{last_seq}:{}",
        host.scope().org_id,
        host.scope().environment_id,
        request.expected_sha256
    );
    let short: String = sha256_hex(seed.as_bytes()).chars().take(32).collect();
    let stage_id = format!("{STAGE_ID_PREFIX}{short}");
    let expires_at_ms = now_ms.saturating_add(ttl_seconds.saturating_mul(1_000));
    let event = StageBeginEvent {
        event_type: EV_BEGUN.to_owned(),
        stage_id: stage_id.clone(),
        org_id: host.scope().org_id.clone(),
        environment_id: host.scope().environment_id.clone(),
        actor: actor.to_owned(),
        mode,
        total_parts: request.total_parts,
        expected_sha256: request.expected_sha256.clone(),
        target: storage::StageTarget {
            kind: request.kind.clone(),
            id: request.id.clone(),
        },
        expected_version: request.expected_version,
        expected_bytes: request.expected_bytes,
        metadata: request.metadata.clone(),
        created_at_ms: now_ms,
        expires_at_ms,
    };
    record_event(host, &begin_key(&stage_id), &event, now_ms).map_err(Refusal::host)?;
    Ok(status_response(&event, None, Vec::new(), now_ms))
}

fn decode_part_bytes(
    request: &StagePartRequest,
    limits: StageLimits,
) -> Result<(Vec<u8>, String), Refusal> {
    let bytes = match (&request.data, &request.data_base64) {
        (Some(text), None) => text.as_bytes().to_vec(),
        (None, Some(encoded)) => BASE64_STANDARD
            .decode(encoded)
            .map_err(|_err| Refusal::invalid("dataBase64 is not valid standard base64"))?,
        _ => {
            return Err(Refusal::invalid(
                "supply exactly one of data or dataBase64 for a stage part",
            ));
        }
    };
    if bytes.len() > limits.max_part_bytes {
        return Err(part_too_large(limits.max_part_bytes));
    }
    let part_sha = sha256_hex(&bytes);
    if let Some(claimed) = request.sha256.as_deref() {
        if !valid_sha256_hex(claimed) {
            return Err(Refusal::invalid(
                "part sha256 must be 64 lower-case hex characters",
            ));
        }
        if claimed != part_sha {
            return Err(Refusal::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::PART_DIGEST_MISMATCH,
                "part bytes do not match the declared sha256",
                format!("expected {claimed}, computed {part_sha}"),
            ));
        }
    }
    Ok((bytes, part_sha))
}

/// `PUT /v1/definitions:stage/{stageId}/parts/{index}`: upload one bounded part.
#[utoipa::path(put, path = "/v1/definitions:stage/{stageId}/parts/{index}", operation_id = "put_definition_stage_part", params(("stageId" = String, Path, description = "The stage identifier."), ("index" = u32, Path, description = "Zero-based part index."), ScopeQuery), request_body = StagePartRequest, responses((status = 200, description = "The stored (or idempotently replayed) part.", body = StagePartResponse), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope, authority, or stage ownership denied.", body = Refusal), (status = 404, description = "The request was refused: stage not found.", body = Refusal), (status = 409, description = "The request was refused: stage closed or conflicting part rewrite.", body = Refusal), (status = 410, description = "The request was refused: stage expired.", body = Refusal), (status = 413, description = "The request was refused: part or aggregate bundle cap exceeded.", body = Refusal), (status = 422, description = "The request was refused: part SHA-256 mismatch.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn put_part<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    stage_id: &str,
    index: u32,
    request: &StagePartRequest,
    now_ms: u64,
) -> Result<StagePartResponse, Refusal> {
    put_part_with_limits(
        host,
        scope,
        actor,
        (stage_id, index),
        request,
        now_ms,
        StageLimits::default(),
    )
}

/// [`put_part`] with explicit [`StageLimits`].
pub fn put_part_with_limits<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    (stage_id, index): (&str, u32),
    request: &StagePartRequest,
    now_ms: u64,
    limits: StageLimits,
) -> Result<StagePartResponse, Refusal> {
    authorize(host, scope, actor, Operation::WriteDefinitions)?;
    let actor = actor.ok_or_else(read_denied)?;
    let (begin, closed_ev, uploaded) = load_owned_stage(host, actor, stage_id)?;
    ensure_open(&begin, closed_ev.as_ref(), now_ms)?;
    if index >= begin.total_parts {
        return Err(Refusal::invalid(format!(
            "part index {index} is out of range for totalParts {}",
            begin.total_parts
        )));
    }
    let (bytes, part_sha) = decode_part_bytes(request, limits)?;
    let already_present = uploaded.contains(&index);
    if !already_present {
        let worst_case = uploaded
            .len()
            .saturating_mul(limits.max_part_bytes)
            .saturating_add(bytes.len());
        let declared_cap = begin
            .expected_bytes
            .and_then(|v| usize::try_from(v).ok())
            .map_or(limits.max_total_bytes, |v| v.min(limits.max_total_bytes));
        if worst_case > declared_cap {
            let exact = sum_uploaded_bytes(host, stage_id, &uploaded)?;
            if exact.saturating_add(bytes.len()) > declared_cap {
                return Err(bundle_too_large(declared_cap));
            }
        }
    }
    let byte_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let event = StagePartEvent {
        event_type: EV_PART.to_owned(),
        stage_id: stage_id.to_owned(),
        index,
        byte_len,
        sha256: part_sha.clone(),
        data_base64: BASE64_STANDARD.encode(&bytes),
    };
    let duplicate = match record_event(host, &part_key(stage_id, index), &event, now_ms) {
        Ok(replayed) => replayed,
        Err(CellError::IdempotencyConflict(_)) => {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                codes::PART_CONFLICT,
                "part was already uploaded with different bytes",
                "retries must send identical bytes, or abort and start a new stage",
            ));
        }
        Err(error) => return Err(Refusal::host(error)),
    };
    let count = if already_present {
        uploaded.len()
    } else {
        uploaded.len().saturating_add(1)
    };
    Ok(StagePartResponse {
        stage_id: stage_id.to_owned(),
        index,
        bytes: byte_len,
        sha256: part_sha,
        uploaded_count: u32::try_from(count).unwrap_or(u32::MAX),
        total_parts: begin.total_parts,
        duplicate,
    })
}

/// `GET /v1/definitions:stage/{stageId}`: inspect durable stage status.
#[utoipa::path(get, path = "/v1/definitions:stage/{stageId}", operation_id = "get_definition_stage", params(("stageId" = String, Path, description = "The stage identifier."), ScopeQuery), responses((status = 200, description = "Current stage status.", body = StageStatusResponse), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope, authority, or stage ownership denied.", body = Refusal), (status = 404, description = "The request was refused: stage not found.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn get_stage<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    stage_id: &str,
    now_ms: u64,
) -> Result<StageStatusResponse, Refusal> {
    authorize(host, scope, actor, Operation::WriteDefinitions)?;
    let actor = actor.ok_or_else(read_denied)?;
    let (begin, closed_ev, uploaded) = load_owned_stage(host, actor, stage_id)?;
    Ok(status_response(
        &begin,
        closed_ev.as_ref(),
        uploaded,
        now_ms,
    ))
}

/// `DELETE /v1/definitions:stage/{stageId}:abort`: abandon an open stage.
#[utoipa::path(delete, path = "/v1/definitions:stage/{stageId}:abort", operation_id = "abort_definition_stage", params(("stageId" = String, Path, description = "The stage identifier."), ScopeQuery), responses((status = 200, description = "The aborted stage status.", body = StageStatusResponse), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope, authority, or stage ownership denied.", body = Refusal), (status = 404, description = "The request was refused: stage not found.", body = Refusal), (status = 409, description = "The request was refused: stage already consumed.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn abort_stage<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    stage_id: &str,
    now_ms: u64,
) -> Result<StageStatusResponse, Refusal> {
    authorize(host, scope, actor, Operation::WriteDefinitions)?;
    let actor = actor.ok_or_else(read_denied)?;
    let (begin, closed_ev, uploaded) = load_owned_stage(host, actor, stage_id)?;
    if let Some(ev) = closed_ev {
        return match ev.status {
            StageStatus::Aborted => Ok(status_response(&begin, Some(&ev), uploaded, now_ms)),
            StageStatus::Consumed | StageStatus::Expired | StageStatus::Open => {
                Err(closed(ev.status))
            }
        };
    }
    let event = StageClosedEvent {
        event_type: EV_CLOSED.to_owned(),
        stage_id: stage_id.to_owned(),
        status: StageStatus::Aborted,
        actor: actor.to_owned(),
        closed_at_ms: now_ms,
        definitions_version: None,
    };
    match record_event(host, &close_key(stage_id), &event, now_ms) {
        Ok(_) => Ok(status_response(&begin, Some(&event), uploaded, now_ms)),
        Err(CellError::IdempotencyConflict(_)) => Err(closed(StageStatus::Consumed)),
        Err(error) => Err(Refusal::host(error)),
    }
}

/// `POST /v1/definitions:stage/{stageId}:admit`: verify digest and run side-effect-free admission.
#[utoipa::path(post, path = "/v1/definitions:stage/{stageId}:admit", operation_id = "admit_definition_stage", params(("stageId" = String, Path, description = "The stage identifier."), ScopeQuery), responses((status = 200, description = "The side-effect-free admission decision.", body = StageAdmitResponse), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope, authority, or stage ownership denied.", body = Refusal), (status = 404, description = "The request was refused: stage not found.", body = Refusal), (status = 409, description = "The request was refused: stage incomplete, closed, or live data conflict.", body = Refusal), (status = 410, description = "The request was refused: stage expired.", body = Refusal), (status = 413, description = "The request was refused: payload or aggregate cap exceeded.", body = Refusal), (status = 422, description = "The request was refused: digest mismatch or inadmissible definitions.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn admit_stage<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    kinds: &DefinitionKinds,
    questions: Option<&dyn AdHocQuestions<E>>,
    stage_id: &str,
    now_ms: u64,
) -> Result<StageAdmitResponse, Refusal> {
    admit_stage_with_limits(
        host,
        scope,
        actor,
        kinds,
        questions,
        (stage_id, now_ms, StageLimits::default()),
    )
}

/// [`admit_stage`] with explicit [`StageLimits`].
pub fn admit_stage_with_limits<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    kinds: &DefinitionKinds,
    questions: Option<&dyn AdHocQuestions<E>>,
    (stage_id, now_ms, limits): (&str, u64, StageLimits),
) -> Result<StageAdmitResponse, Refusal> {
    authorize(host, scope, actor, Operation::WriteDefinitions)?;
    let actor_id = actor.ok_or_else(read_denied)?;
    let (begin, closed_ev, uploaded) = load_owned_stage(host, actor_id, stage_id)?;
    ensure_open(&begin, closed_ev.as_ref(), now_ms)?;
    let (body, sha256, bytes) = reassemble_verified(host, &begin, &uploaded, limits)?;
    match begin.mode {
        StageMode::Bundle => {
            let mut candidate = build_bundle_candidate(host, &body, limits)?;
            let approvals = check_riding_approvals(host, actor_id, kinds, &candidate, None)?;
            attach_planned_approvals(&mut candidate.plan, &approvals);
            Ok(StageAdmitResponse {
                stage_id: stage_id.to_owned(),
                mode: StageMode::Bundle,
                admitted: true,
                sha256,
                bytes,
                plan: Some(candidate.plan),
                definition: None,
            })
        }
        StageMode::Definition => {
            let payload = RawValue::from_string(body).map_err(|err| {
                Refusal::invalid(format!("staged definition payload is not JSON: {err}"))
            })?;
            let req = AdmitDefinitionRequest {
                kind: begin.target.kind.unwrap_or_default(),
                id: begin.target.id.unwrap_or_default(),
                payload,
            };
            let decision = admit_definition(host, scope, actor, kinds, questions, &req)?;
            Ok(StageAdmitResponse {
                stage_id: stage_id.to_owned(),
                mode: StageMode::Definition,
                admitted: decision.admitted,
                sha256,
                bytes,
                plan: None,
                definition: Some(decision),
            })
        }
    }
}

/// `POST /v1/definitions:stage/{stageId}:install`: verify the digest and activate definitions and their quantity ledgers atomically.
#[utoipa::path(post, path = "/v1/definitions:stage/{stageId}:install", operation_id = "install_definition_stage", params(("stageId" = String, Path, description = "The stage identifier."), ScopeQuery), request_body = StageInstallRequest, responses((status = 200, description = "The atomically activated definitions.", body = StageInstallResponse), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope, authority, or stage ownership denied.", body = Refusal), (status = 404, description = "The request was refused: stage not found.", body = Refusal), (status = 409, description = "The request was refused: stage incomplete/closed, stale version, or live data conflict.", body = Refusal), (status = 410, description = "The request was refused: stage expired.", body = Refusal), (status = 413, description = "The request was refused: payload or aggregate cap exceeded.", body = Refusal), (status = 422, description = "The request was refused: digest mismatch or inadmissible definitions.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn install_stage<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    kinds: &DefinitionKinds,
    questions: Option<&dyn AdHocQuestions<E>>,
    (stage_id, request, now_ms): (&str, &StageInstallRequest, u64),
) -> Result<StageInstallResponse, Refusal> {
    install_stage_with_limits(
        host,
        scope,
        actor,
        kinds,
        questions,
        (stage_id, request, now_ms, StageLimits::default()),
    )
}

/// [`install_stage`] with explicit [`StageLimits`].
pub fn install_stage_with_limits<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    kinds: &DefinitionKinds,
    questions: Option<&dyn AdHocQuestions<E>>,
    (stage_id, request, now_ms, limits): (&str, &StageInstallRequest, u64, StageLimits),
) -> Result<StageInstallResponse, Refusal> {
    authorize(host, scope, actor, Operation::WriteDefinitions)?;
    let actor_id = actor.ok_or_else(read_denied)?;
    let (begin, closed_ev, uploaded) = load_owned_stage(host, actor_id, stage_id)?;
    ensure_open(&begin, closed_ev.as_ref(), now_ms)?;
    let (body, sha256, bytes) = reassemble_verified(host, &begin, &uploaded, limits)?;
    let (response, consumed_version) = match begin.mode {
        StageMode::Bundle => {
            let applied = apply_staged_bundle(
                host,
                actor_id,
                kinds,
                (&begin, &body, request, now_ms),
                limits,
            )?;
            let version = applied.definitions_version;
            (
                StageInstallResponse {
                    stage_id: stage_id.to_owned(),
                    mode: StageMode::Bundle,
                    installed: applied.outcome == ApplyOutcome::Installed,
                    sha256,
                    bytes,
                    applied: Some(applied),
                    definition: None,
                },
                Some(version),
            )
        }
        StageMode::Definition => {
            let expected =
                resolve_expected_version(begin.expected_version, None, request.expected_version)?;
            let payload = RawValue::from_string(body).map_err(|err| {
                Refusal::invalid(format!("staged definition payload is not JSON: {err}"))
            })?;
            let req = InstallDefinitionRequest {
                kind: begin.target.kind.unwrap_or_default(),
                id: begin.target.id.unwrap_or_default(),
                payload,
                expected_version: expected,
                signoff: request.signoff.as_ref().map(|signoff| SignoffRequest {
                    restatement_sha256: signoff.restatement_sha256.clone(),
                }),
            };
            let installed = install_definition(host, scope, actor, kinds, questions, &req, now_ms)?;
            let version = installed.version;
            (
                StageInstallResponse {
                    stage_id: stage_id.to_owned(),
                    mode: StageMode::Definition,
                    installed: installed.installed,
                    sha256,
                    bytes,
                    applied: None,
                    definition: Some(installed),
                },
                Some(version),
            )
        }
    };
    let consumed = StageClosedEvent {
        event_type: EV_CLOSED.to_owned(),
        stage_id: stage_id.to_owned(),
        status: StageStatus::Consumed,
        actor: actor_id.to_owned(),
        closed_at_ms: now_ms,
        definitions_version: consumed_version,
    };
    record_event(host, &close_key(stage_id), &consumed, now_ms).map_err(Refusal::host)?;
    Ok(response)
}

/// Transport adapter for `/v1/definitions:stage*`, enforcing method, scope,
/// authorization, and JSON decoding before invoking the shared stage service.
pub fn dispatch<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    actor: Option<&str>,
    route: StageRoute<'_>,
    (method, scope, body, now_ms): (&str, &ScopeQuery, &str, u64),
) -> Result<String, Refusal> {
    let expected_method = match route {
        StageRoute::Begin | StageRoute::Admit(_) | StageRoute::Install(_) => "POST",
        StageRoute::Part(_, _) => "PUT",
        StageRoute::Get(_) => "GET",
        StageRoute::Abort(_) => "DELETE",
    };
    if method != expected_method {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            format!("this definitions staging route takes {expected_method}"),
        ));
    }
    let host = host.ok_or_else(read_denied)?;
    authorize(host, scope, actor, Operation::WriteDefinitions)?;
    match route {
        StageRoute::Begin => {
            let req: BeginStageRequest = serde_json::from_str(body).map_err(|error| {
                Refusal::invalid(format!("the request body is not a stage request: {error}"))
            })?;
            serde_json::to_string(&begin_stage(host, scope, actor, &req, now_ms)?)
                .map_err(Refusal::host)
        }
        StageRoute::Part(stage_id, index_text) => {
            let index = index_text
                .parse::<u32>()
                .map_err(|_err| Refusal::invalid("stage part index must be a whole number"))?;
            let req: StagePartRequest = serde_json::from_str(body).map_err(|error| {
                Refusal::invalid(format!(
                    "the request body is not a stage part request: {error}"
                ))
            })?;
            serde_json::to_string(&put_part(
                host, scope, actor, stage_id, index, &req, now_ms,
            )?)
            .map_err(Refusal::host)
        }
        StageRoute::Get(stage_id) => {
            serde_json::to_string(&get_stage(host, scope, actor, stage_id, now_ms)?)
                .map_err(Refusal::host)
        }
        StageRoute::Abort(stage_id) => {
            serde_json::to_string(&abort_stage(host, scope, actor, stage_id, now_ms)?)
                .map_err(Refusal::host)
        }
        StageRoute::Admit(stage_id) => {
            if !body.trim().is_empty() {
                let parsed: BTreeMap<String, Value> =
                    serde_json::from_str(body).map_err(|error| {
                        Refusal::invalid(format!("the request body must be empty or {{}}: {error}"))
                    })?;
                if !parsed.is_empty() {
                    return Err(Refusal::invalid(
                        "stage admit accepts an empty body or empty JSON object",
                    ));
                }
            }
            serde_json::to_string(&admit_stage(
                host, scope, actor, kinds, questions, stage_id, now_ms,
            )?)
            .map_err(Refusal::host)
        }
        StageRoute::Install(stage_id) => {
            let req = if body.trim().is_empty() {
                StageInstallRequest::default()
            } else {
                serde_json::from_str(body).map_err(|error| {
                    Refusal::invalid(format!(
                        "the request body is not a stage install request: {error}"
                    ))
                })?
            };
            serde_json::to_string(&install_stage(
                host,
                scope,
                actor,
                kinds,
                questions,
                (stage_id, &req, now_ms),
            )?)
            .map_err(Refusal::host)
        }
    }
}
