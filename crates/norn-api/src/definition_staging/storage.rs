//! Durable SQLite ledger storage for multi-part definition stages.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::{CellError, MAIN_WORLD};
use norn_kernel::LogicalTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{StageLimits, StageMode, StageStatus, StageStatusResponse, codes};
use crate::authz::read_denied;
use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::uploads::sha256_hex;

pub(super) const STAGE_ID_PREFIX: &str = "stg_";
pub(super) const KEY_BEGIN_PREFIX: &str = "def-stage:begin:";
pub(super) const KEY_PART_PREFIX: &str = "def-stage:part:";
pub(super) const KEY_CLOSE_PREFIX: &str = "def-stage:close:";
pub(super) const EV_BEGUN: &str = "definition.stage.begun";
pub(super) const EV_PART: &str = "definition.stage.part";
pub(super) const EV_CLOSED: &str = "definition.stage.closed";
const RECEIPT_PAGE_LIMIT: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StageBeginEvent {
    #[serde(rename = "type")]
    pub(super) event_type: String,
    pub(super) stage_id: String,
    pub(super) org_id: String,
    pub(super) environment_id: String,
    pub(super) actor: String,
    pub(super) mode: StageMode,
    pub(super) total_parts: u32,
    pub(super) expected_sha256: String,
    #[serde(flatten)]
    pub(super) target: StageTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) expected_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) expected_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) metadata: Option<BTreeMap<String, Value>>,
    pub(super) created_at_ms: u64,
    pub(super) expires_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct StageTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StagePartEvent {
    #[serde(rename = "type")]
    pub(super) event_type: String,
    pub(super) stage_id: String,
    pub(super) index: u32,
    pub(super) byte_len: u64,
    pub(super) sha256: String,
    pub(super) data_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StageClosedEvent {
    #[serde(rename = "type")]
    pub(super) event_type: String,
    pub(super) stage_id: String,
    pub(super) status: StageStatus,
    pub(super) actor: String,
    pub(super) closed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) definitions_version: Option<u64>,
}

pub(super) fn begin_key(stage_id: &str) -> String {
    format!("{KEY_BEGIN_PREFIX}{stage_id}")
}

pub(super) fn part_key(stage_id: &str, index: u32) -> String {
    format!("{KEY_PART_PREFIX}{stage_id}:{index}")
}

pub(super) fn close_key(stage_id: &str) -> String {
    format!("{KEY_CLOSE_PREFIX}{stage_id}")
}

pub(super) fn valid_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_stage_id(stage_id: &str) -> bool {
    let Some(hex) = stage_id.strip_prefix(STAGE_ID_PREFIX) else {
        return false;
    };
    hex.len() == 32
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn not_found() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        codes::NOT_FOUND,
        "no such definition stage",
        "start a stage with POST /v1/definitions:stage first",
    )
}

pub(super) fn expired() -> Refusal {
    Refusal::new(
        StatusCode::GONE,
        codes::EXPIRED,
        "the definition stage has expired",
        "begin a new stage and re-upload its parts before the TTL elapses",
    )
}

pub(super) fn closed(status: StageStatus) -> Refusal {
    let label = match status {
        StageStatus::Consumed => "consumed",
        StageStatus::Aborted => "aborted",
        StageStatus::Expired => "expired",
        StageStatus::Open => "closed",
    };
    Refusal::new(
        StatusCode::CONFLICT,
        codes::CLOSED,
        format!("the definition stage is already {label}"),
        "begin a new stage for another activation",
    )
}

pub(super) fn bundle_too_large(max_bytes: usize) -> Refusal {
    Refusal::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        codes::BUNDLE_TOO_LARGE,
        "the staged bundle exceeds the aggregate size cap",
        format!("a staged bundle is at most {max_bytes} bytes in total"),
    )
}

pub(super) fn part_too_large(max_bytes: usize) -> Refusal {
    Refusal::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        codes::PART_TOO_LARGE,
        "the staged part exceeds the per-part payload cap",
        format!("each part is at most {max_bytes} bytes"),
    )
}

pub(super) fn record_event<E: SqlEngine, T: Serialize>(
    host: &DevHost<E>,
    key: &str,
    event: &T,
    now_ms: u64,
) -> Result<bool, CellError> {
    let encoded = norn_ir::runtime::encode(event).map_err(CellError::Encoding)?;
    let mut cell = host
        .cell()
        .map_err(|err| CellError::Engine(err.explanation))?;
    let floor = cell.now().as_millis();
    if now_ms > floor {
        cell.advance_to(LogicalTime::from_millis(now_ms));
    }
    let outcome = cell.record_privacy_event(key, encoded)?;
    Ok(matches!(outcome, norn_cell::CommitOutcome::Replayed(_)))
}

fn read_event_by_key<E: SqlEngine, T: serde::de::DeserializeOwned>(
    reader: &norn_cell::StoreReader<'_, E>,
    key: &str,
    expected_type: &str,
) -> Result<Option<T>, Refusal> {
    let Some(receipt) = reader
        .receipt_by_idempotency_key(MAIN_WORLD, key)
        .map_err(Refusal::host)?
    else {
        return Ok(None);
    };
    let seq = receipt.body.first_event_seq;
    let Some(entry) = reader
        .ledger_page(seq.saturating_sub(1), 1)
        .map_err(Refusal::host)?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let json = serde_json::to_value(&entry.event).map_err(Refusal::host)?;
    if json.get("type").and_then(Value::as_str) != Some(expected_type) {
        return Ok(None);
    }
    serde_json::from_value(json)
        .map(Some)
        .map_err(Refusal::host)
}

pub(super) fn count_open_stages<E: SqlEngine>(
    host: &DevHost<E>,
    now_ms: u64,
) -> Result<(usize, u64), Refusal> {
    let cell = host.cell()?;
    let reader = cell.store().read();
    let mut begun: BTreeMap<String, u64> = BTreeMap::new();
    let mut closed_ids: BTreeSet<String> = BTreeSet::new();
    let mut after = 0_u64;
    loop {
        let page = reader
            .receipts_after(after, RECEIPT_PAGE_LIMIT)
            .map_err(Refusal::host)?;
        let count = page.len();
        for receipt in page {
            after = receipt.body.commit_seq;
            let Some(key) = receipt.body.idempotency_key.as_deref() else {
                continue;
            };
            if let Some(id) = key.strip_prefix(KEY_BEGIN_PREFIX) {
                begun.insert(id.to_owned(), receipt.body.first_event_seq);
            } else if let Some(id) = key.strip_prefix(KEY_CLOSE_PREFIX) {
                closed_ids.insert(id.to_owned());
            }
        }
        if count < RECEIPT_PAGE_LIMIT {
            break;
        }
    }
    let mut open = 0_usize;
    for (id, seq) in begun {
        if closed_ids.contains(&id) {
            continue;
        }
        let Some(entry) = reader
            .ledger_page(seq.saturating_sub(1), 1)
            .map_err(Refusal::host)?
            .into_iter()
            .next()
        else {
            continue;
        };
        let json = serde_json::to_value(&entry.event).map_err(Refusal::host)?;
        if let Ok(event) = serde_json::from_value::<StageBeginEvent>(json)
            && event.event_type == EV_BEGUN
            && now_ms < event.expires_at_ms
        {
            open = open.saturating_add(1);
        }
    }
    Ok((open, after))
}

pub(super) fn load_owned_stage<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    stage_id: &str,
) -> Result<(StageBeginEvent, Option<StageClosedEvent>, Vec<u32>), Refusal> {
    if !valid_stage_id(stage_id) {
        return Err(not_found());
    }
    let cell = host.cell()?;
    let reader = cell.store().read();
    let Some(begin) =
        read_event_by_key::<E, StageBeginEvent>(&reader, &begin_key(stage_id), EV_BEGUN)?
    else {
        return Err(not_found());
    };
    if begin.org_id != host.scope().org_id
        || begin.environment_id != host.scope().environment_id
        || begin.actor != actor
    {
        return Err(read_denied());
    }
    let closed_ev =
        read_event_by_key::<E, StageClosedEvent>(&reader, &close_key(stage_id), EV_CLOSED)?;
    let mut uploaded = Vec::new();
    for index in 0..begin.total_parts {
        if reader
            .receipt_by_idempotency_key(MAIN_WORLD, &part_key(stage_id, index))
            .map_err(Refusal::host)?
            .is_some()
        {
            uploaded.push(index);
        }
    }
    Ok((begin, closed_ev, uploaded))
}

pub(super) fn effective_status(
    begin: &StageBeginEvent,
    closed_ev: Option<&StageClosedEvent>,
    now_ms: u64,
) -> StageStatus {
    if let Some(closed_ev) = closed_ev {
        return closed_ev.status;
    }
    if now_ms >= begin.expires_at_ms {
        StageStatus::Expired
    } else {
        StageStatus::Open
    }
}

pub(super) fn status_response(
    begin: &StageBeginEvent,
    closed_ev: Option<&StageClosedEvent>,
    uploaded_parts: Vec<u32>,
    now_ms: u64,
) -> StageStatusResponse {
    let uploaded_count = u32::try_from(uploaded_parts.len()).unwrap_or(u32::MAX);
    StageStatusResponse {
        stage_id: begin.stage_id.clone(),
        status: effective_status(begin, closed_ev, now_ms),
        mode: begin.mode,
        total_parts: begin.total_parts,
        uploaded_parts,
        uploaded_count,
        expected_sha256: begin.expected_sha256.clone(),
        kind: begin.target.kind.clone(),
        id: begin.target.id.clone(),
        expected_version: begin.expected_version,
        expected_bytes: begin.expected_bytes,
        metadata: begin.metadata.clone(),
        created_at_ms: begin.created_at_ms,
        expires_at_ms: begin.expires_at_ms,
        consumed_definitions_version: closed_ev.and_then(|ev| ev.definitions_version),
    }
}

pub(super) fn ensure_open(
    begin: &StageBeginEvent,
    closed_ev: Option<&StageClosedEvent>,
    now_ms: u64,
) -> Result<(), Refusal> {
    if let Some(ev) = closed_ev {
        return Err(closed(ev.status));
    }
    if now_ms >= begin.expires_at_ms {
        return Err(expired());
    }
    Ok(())
}

pub(super) fn sum_uploaded_bytes<E: SqlEngine>(
    host: &DevHost<E>,
    stage_id: &str,
    indices: &[u32],
) -> Result<usize, Refusal> {
    let cell = host.cell()?;
    let reader = cell.store().read();
    let mut total = 0_usize;
    for &index in indices {
        let Some(part) =
            read_event_by_key::<E, StagePartEvent>(&reader, &part_key(stage_id, index), EV_PART)?
        else {
            continue;
        };
        let len = usize::try_from(part.byte_len).unwrap_or(usize::MAX);
        total = total.saturating_add(len);
    }
    Ok(total)
}

pub(super) fn reassemble_verified<E: SqlEngine>(
    host: &DevHost<E>,
    begin: &StageBeginEvent,
    uploaded: &[u32],
    limits: StageLimits,
) -> Result<(String, String, u64), Refusal> {
    let expected_count = usize::try_from(begin.total_parts).unwrap_or(usize::MAX);
    if uploaded.len() != expected_count {
        let missing = expected_count.saturating_sub(uploaded.len());
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            codes::INCOMPLETE,
            "the definition stage is incomplete",
            format!("{missing} part(s) have not been uploaded yet"),
        ));
    }
    let cell = host.cell()?;
    let reader = cell.store().read();
    let mut assembled = Vec::new();
    for index in 0..begin.total_parts {
        let Some(part) = read_event_by_key::<E, StagePartEvent>(
            &reader,
            &part_key(&begin.stage_id, index),
            EV_PART,
        )?
        else {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                codes::INCOMPLETE,
                "the definition stage is incomplete",
                format!("part {index} is missing"),
            ));
        };
        let bytes = BASE64_STANDARD
            .decode(&part.data_base64)
            .map_err(Refusal::host)?;
        if bytes.len() > limits.max_part_bytes {
            return Err(part_too_large(limits.max_part_bytes));
        }
        if assembled.len().saturating_add(bytes.len()) > limits.max_total_bytes {
            return Err(bundle_too_large(limits.max_total_bytes));
        }
        if sha256_hex(&bytes) != part.sha256 {
            return Err(Refusal::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::DIGEST_MISMATCH,
                "a stored stage part failed integrity verification",
                format!("part {index} digest does not match its recorded digest"),
            ));
        }
        assembled.extend_from_slice(&bytes);
    }
    let total_len = u64::try_from(assembled.len()).unwrap_or(u64::MAX);
    if begin
        .expected_bytes
        .is_some_and(|declared| declared != total_len)
    {
        return Err(Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::DIGEST_MISMATCH,
            "the reassembled bundle length does not match expectedBytes",
            "re-upload parts matching the declared stage length and digest",
        ));
    }
    let actual_sha256 = sha256_hex(&assembled);
    if actual_sha256 != begin.expected_sha256 {
        return Err(Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::DIGEST_MISMATCH,
            "the reassembled bundle SHA-256 does not match expectedSha256",
            format!(
                "expected {}, computed {actual_sha256}",
                begin.expected_sha256
            ),
        ));
    }
    let text = String::from_utf8(assembled).map_err(|_err| {
        Refusal::invalid("the reassembled staged bundle is not valid UTF-8 JSON text")
    })?;
    Ok((text, actual_sha256, total_len))
}
