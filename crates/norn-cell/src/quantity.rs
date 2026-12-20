use std::collections::{BTreeMap, BTreeSet};

use norn_ir::quantity_ledger::{QuantityBalanceVersion, QuantityOperation, QuantityRequest};
use norn_kernel::quantity::{
    OriginalPostingState, QuantityBalance, QuantityError, QuantityKey, QuantityPlan,
    QuantityPosting, QuantityReservation, QuantityResult, QuantityState, preflight_quantity,
    prepare_quantity, quantity_legs,
};
use serde::de::DeserializeOwned;

use crate::codec::{canonical_json, hash_json};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::read::{HostReader, LedgerEntry, to_i64, to_u64};
use crate::{CellError, CommitBatch, Model, Receipt, ReceiptBody};

pub(crate) mod install;
mod replay;
pub(crate) use replay::QuantityReplay;
#[cfg(all(test, feature = "native"))]
mod tests;

pub(crate) const EXPIRY_TIMER_PREFIX: &str = "norn.quantity.expiry/";
const MAX_RECORD_BYTES: usize = norn_kernel::quantity::MAX_QUANTITY_RECORD_BYTES;

const BOUNDARY_SQL: &str = r#"SELECT "first_event_seq", "commit_seq" FROM "_norn_receipt" WHERE "has_quantity"=1 AND "first_event_seq">0 ORDER BY "first_event_seq" LIMIT 1"#;
const LATEST_TRANSITION_SQL: &str = r#"SELECT "commit_seq" FROM "_norn_ledger" WHERE "world"=?1 AND "qty_ledger"=?2 AND "event_kind" IN (1, 2) AND EXISTS (SELECT 1 FROM "_norn_receipt" AS r WHERE r."commit_seq"="_norn_ledger"."commit_seq" AND r."has_quantity"=1) AND "seq">?3 ORDER BY "seq" DESC LIMIT 1"#;
const REVERSAL_EVIDENCE_SQL: &str = r#"SELECT "commit_seq" FROM "_norn_ledger" WHERE "world"=?1 AND "qty_ledger"=?2 AND "qty_original_id"=?3 AND "event_kind"=2 AND "seq">?4 AND EXISTS (SELECT 1 FROM "_norn_receipt" AS r WHERE r."commit_seq"="_norn_ledger"."commit_seq" AND r."has_quantity"=1) LIMIT 2"#;

fn corrupt() -> CellError {
    QuantityError::Corrupt.into()
}

pub(crate) fn expiry_timer_id(
    world: &str,
    ledger: &str,
    reservation: &str,
) -> Result<String, CellError> {
    Ok(format!(
        "{EXPIRY_TIMER_PREFIX}{}",
        hash_json(&(world, ledger, reservation))?
    ))
}

pub(crate) fn expiry_timer(
    world: &str,
    ledger: &str,
    reservation: &str,
    due: u64,
) -> Result<norn_ir::RuntimeValue, CellError> {
    norn_ir::runtime::encode(&serde_json::json!({"world": world, "ledger": ledger, "reservation": reservation, "due": due})).map_err(CellError::Encoding)
}

pub(crate) fn clock_floor<S: SqlEngine>(engine: &S) -> Result<u64, CellError> {
    engine.query_optional(
        r#"SELECT c.logical_time,c.commit_seq,c.receipt_hash,r.world,r.commit_seq,r.receipt_hash,r.receipt FROM "_norn_clock" AS c LEFT JOIN "_norn_receipt" AS r ON r.commit_seq=(SELECT MAX(commit_seq) FROM "_norn_receipt") WHERE c.id=1"#,
        &[],
        |row| {
            let projected = (to_u64(row.get(0)?, "cell clock")?, to_u64(row.get(1)?, "clock commit")?, row.get::<String>(2)?);
            let record_val = row.get_ref(6)?;
            if matches!(record_val, SqlValue::Null) {
                return if projected == (0, 0, String::new()) { Ok(0) } else { Err(corrupt()) };
            }
            let record = crate::compression::decode_payload(engine, record_val)?;
            let body: ReceiptBody = serde_json::from_str(&record)?;
            let (world, seq, hash): (String, u64, String) = (row.get(3)?, to_u64(row.get(4)?, "clock receipt")?, row.get(5)?);
            if body.world != world || body.commit_seq != seq || hash_json(&body)? != hash || projected != (body.logical_time, seq, hash) {
                return Err(corrupt());
            }
            Ok(projected.0)
        },
    )?.ok_or_else(corrupt)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FormatBoundary {
    pub seq: u64,
    pub commit_seq: u64,
}

fn boundary_event_for(
    format: &str,
    boundary: FormatBoundary,
) -> Result<norn_ir::RuntimeValue, CellError> {
    norn_ir::runtime::encode(&serde_json::json!({"type": format, "quantityBoundary": boundary}))
        .map_err(CellError::Encoding)
}

pub(crate) fn boundary_marker(
    entry: &LedgerEntry,
    receipt: &ReceiptBody,
) -> Result<Option<FormatBoundary>, CellError> {
    let format = entry
        .event
        .get("type")
        .and_then(norn_ir::RuntimeValue::as_str);
    if receipt.quantity.is_none()
        || !matches!(
            format,
            Some(crate::system::STORE_FORMAT | crate::system::LEGACY_STORE_FORMAT)
        )
    {
        return Ok(None);
    }
    let boundary = FormatBoundary {
        seq: entry.seq,
        commit_seq: entry.commit_seq,
    };
    if entry.event != boundary_event_for(format.unwrap_or_default(), boundary)?
        || receipt.first_event_seq != entry.seq
    {
        return Err(corrupt());
    }
    Ok(Some(boundary))
}

pub(crate) fn admission_boundary<S: SqlEngine>(
    engine: &S,
    cached: Option<FormatBoundary>,
) -> Result<Option<FormatBoundary>, CellError> {
    let boundary = if cached.is_some() {
        cached
    } else {
        match engine.query(BOUNDARY_SQL, &[])?.as_slice() {
            [] => None,
            [values] => {
                let r = SqlRow(values.clone());
                Some(FormatBoundary {
                    seq: to_u64(r.get(0)?, "quantity boundary")?,
                    commit_seq: to_u64(r.get(1)?, "quantity boundary commit")?,
                })
            }
            [_, _, ..] => return Err(corrupt()),
        }
    };
    validate_boundary(engine, boundary)?;
    Ok(boundary)
}

pub(crate) fn format_boundary<S: SqlEngine>(
    engine: &S,
) -> Result<Option<FormatBoundary>, CellError> {
    admission_boundary(engine, None)
}

pub(crate) fn validate_boundary<S: SqlEngine>(
    engine: &S,
    boundary: Option<FormatBoundary>,
) -> Result<(), CellError> {
    let format: String = engine.query_row(
        r#"SELECT "value" FROM "_norn_meta" WHERE "key"='format'"#,
        &[],
        |r| r.get(0),
    )?;
    let pointer: Option<String> = engine.query_optional(
        r#"SELECT "value" FROM "_norn_meta" WHERE "key"='quantity:boundary'"#,
        &[],
        |r| r.get(0),
    )?;
    let Some(boundary) = boundary else {
        if format != crate::system::STORE_FORMAT
            || pointer.is_some()
            || engine
                .query_optional(
                    r#"SELECT 1 FROM "_norn_quantity_ledger" LIMIT 1"#,
                    &[],
                    |r| r.get::<i64>(0),
                )?
                .is_some()
        {
            return Err(corrupt());
        }
        return Ok(());
    };
    if format != crate::system::STORE_FORMAT
        || decode::<FormatBoundary>(&pointer.ok_or_else(corrupt)?)? != boundary
    {
        return Err(corrupt());
    }
    let ev = engine.query_optional(
        r#"SELECT "world", "event", "prev_hash", "hash", "commit_seq" FROM "_norn_ledger" WHERE "seq"=?1"#,
        params![to_i64(boundary.seq, "quantity boundary")?],
        |r| {
            Ok((
                r.get::<String>(0)?,
                crate::compression::decode_payload(engine, r.get_ref(1)?)?,
                r.get::<String>(2)?,
                r.get::<String>(3)?,
                r.get::<i64>(4)?,
            ))
        },
    )?.ok_or_else(corrupt)?;
    let event = norn_ir::RuntimeValue::from_json_text(&ev.1)?;
    let receipt = receipt_evidence(engine, &ev.0, boundary.commit_seq)?;
    if boundary.seq == 0
        || boundary.commit_seq == 0
        || ev.4 != to_i64(boundary.commit_seq, "quantity boundary commit")?
        || !matches!(
            event.get("type").and_then(norn_ir::RuntimeValue::as_str),
            Some(crate::system::STORE_FORMAT | crate::system::LEGACY_STORE_FORMAT)
        )
        || event
            != boundary_event_for(
                event
                    .get("type")
                    .and_then(norn_ir::RuntimeValue::as_str)
                    .unwrap_or_default(),
                boundary,
            )?
        || !crate::fork_evidence::receipt_entry_hash_ok(
            &receipt,
            boundary.seq,
            &event,
            &ev.2,
            &ev.3,
        )?
        || receipt.first_event_seq != boundary.seq
        || receipt.event_count < 2
        || receipt.quantity.is_none()
    {
        return Err(corrupt());
    }
    transition_requests(engine, &ev.0, ev.4)?;
    Ok(())
}

pub(crate) fn establish_boundary<S: SqlEngine>(
    engine: &S,
    boundary: FormatBoundary,
) -> Result<(), CellError> {
    engine.execute(
        r#"INSERT INTO "_norn_meta" ("key", "value") VALUES ('quantity:boundary', ?1)"#,
        params![canonical_json(&boundary)?],
    )?;
    engine.execute(
        r#"UPDATE "_norn_meta" SET "value"=?1 WHERE "key"='format'"#,
        params![crate::system::STORE_FORMAT],
    )
}

fn check_expiry_timer_effects(batch: &CommitBatch) -> Result<(), CellError> {
    if batch.effects.iter().any(|e| {
        e.expiry_timer_id()
            .is_some_and(|id| id.starts_with(EXPIRY_TIMER_PREFIX))
    }) {
        return Err(QuantityError::InvalidContract.into());
    }
    if let Some(crate::Consumption::Timer { timer_id, .. }) = &batch.consumes
        && timer_id.starts_with(EXPIRY_TIMER_PREFIX)
        && batch.quantity.as_ref().is_none_or(|reqs| {
            reqs.iter().all(|req| match &req.operation {
                QuantityOperation::Expire { reservation_id } => {
                    expiry_timer_id(&batch.world, &req.ledger_id, reservation_id)
                        .ok()
                        .as_ref()
                        != Some(timer_id)
                }
                QuantityOperation::Define { .. }
                | QuantityOperation::Post { .. }
                | QuantityOperation::Reserve { .. }
                | QuantityOperation::PostReservation { .. }
                | QuantityOperation::Void { .. }
                | QuantityOperation::Reverse { .. } => true,
            })
        })
    {
        return Err(QuantityError::InvalidContract.into());
    }
    Ok(())
}

pub(crate) fn retry_input(batch: &CommitBatch) -> Result<norn_ir::RuntimeValue, CellError> {
    let mut input = batch.clone();
    input.logical_time = 0;
    input.quantity_intent = crate::store::QuantityIntentPin::None;
    norn_ir::runtime::encode(&input).map_err(CellError::Encoding)
}

pub(crate) fn retry_identity(
    input: &norn_ir::RuntimeValue,
    definitions_version: u64,
) -> Result<String, CellError> {
    hash_json(&("norn.quantity.retry/2", definitions_version, input))
}

fn distinct_batch(requests: &[QuantityRequest]) -> bool {
    let mut ledgers = BTreeSet::new();
    (1..=100).contains(&requests.len()) && requests.iter().all(|r| ledgers.insert(&r.ledger_id))
}

fn check_batch_eligibility(
    requests: &crate::store::QuantityBatch<QuantityRequest>,
) -> Result<(), CellError> {
    if !distinct_batch(requests) || canonical_json(requests)?.len() > MAX_RECORD_BYTES {
        return Err(QuantityError::InvalidContract.into());
    }
    Ok(())
}

pub(crate) fn admit_events<S: SqlEngine>(
    engine: &S,
    model: &Model,
    batch: &CommitBatch,
    boundary: Option<FormatBoundary>,
    prior: Option<&Receipt>,
    store_format: &str,
) -> Result<(CommitBatch, Option<FormatBoundary>), CellError> {
    let is_kind = |e: &norn_ir::RuntimeValue, k: &str| {
        e.get("type").and_then(norn_ir::RuntimeValue::as_str) == Some(k)
    };
    let is_store_format = |e: &norn_ir::RuntimeValue| {
        [
            crate::system::STORE_FORMAT,
            crate::system::LEGACY_STORE_FORMAT,
        ]
        .into_iter()
        .any(|format| is_kind(e, format))
    };
    let mut candidate = batch.clone();
    check_expiry_timer_effects(batch)?;
    let Some(requests) = &batch.quantity else {
        if batch.quantity_intent.is_some()
            || candidate
                .events
                .iter()
                .any(|e| is_kind(e, "quantity.transition") || is_store_format(e))
        {
            return Err(QuantityError::InvalidContract.into());
        }
        return Ok((candidate, None));
    };
    check_batch_eligibility(requests)?;
    for req in requests.iter() {
        check_request(engine, batch, req)?;
    }
    let new_boundary = if boundary.is_none() {
        let reader = HostReader::new(engine, model);
        Some(FormatBoundary {
            seq: reader.ledger_tail()?.0.checked_add(1).ok_or_else(corrupt)?,
            commit_seq: reader.next_commit_seq()?,
        })
    } else {
        None
    };
    let establishing = new_boundary
        .or_else(|| boundary.filter(|b| prior.is_some_and(|r| r.body.commit_seq == b.commit_seq)));
    let events = requests
        .iter()
        .map(transition_event)
        .collect::<Result<Vec<_>, _>>()?;
    let supplied = candidate
        .events
        .iter()
        .any(|e| is_kind(e, "quantity.transition"));
    if supplied
        && (!candidate.events.ends_with(&events)
            || candidate
                .events
                .iter()
                .take(candidate.events.len().saturating_sub(events.len()))
                .any(|e| is_kind(e, "quantity.transition")))
    {
        return Err(QuantityError::InvalidContract.into());
    }
    if let Some(boundary) = establishing {
        let expected = boundary_event_for(store_format, boundary)?;
        if candidate
            .events
            .iter()
            .enumerate()
            .any(|(i, e)| is_store_format(e) && (i != 0 || e != &expected))
        {
            return Err(QuantityError::InvalidContract.into());
        }
        if candidate.events.first() != Some(&expected) {
            candidate.events.insert(0, expected);
        }
    } else if candidate.events.iter().any(is_store_format) {
        return Err(QuantityError::InvalidContract.into());
    }
    if !supplied {
        candidate.events.extend(events);
    }
    Ok((candidate, new_boundary))
}

pub(crate) fn transition_event(
    request: &QuantityRequest,
) -> Result<norn_ir::RuntimeValue, CellError> {
    norn_ir::runtime::encode(
        &serde_json::json!({"type": "quantity.transition", "request": request}),
    )
    .map_err(CellError::Encoding)
}

fn receipt_evidence<S: SqlEngine>(
    engine: &S,
    world: &str,
    commit_seq: u64,
) -> Result<ReceiptBody, CellError> {
    let (text, hash): (String, String) = engine.query_optional(
        r#"SELECT "receipt", "receipt_hash" FROM "_norn_receipt" WHERE "commit_seq"=?1 AND "world"=?2"#,
        params![to_i64(commit_seq, "quantity receipt")?, world],
        |row| Ok((crate::compression::decode_payload(engine, row.get_ref(0)?)?, row.get(1)?)),
    )?.ok_or_else(corrupt)?;
    let body: ReceiptBody = serde_json::from_str(&text)?;
    if body.commit_seq != commit_seq || body.world != world || hash_json(&body)? != hash {
        return Err(corrupt());
    }
    Ok(body)
}

pub(crate) fn check_request<S: SqlEngine>(
    engine: &S,
    batch: &CommitBatch,
    request: &QuantityRequest,
) -> Result<(), CellError> {
    for id in [
        batch.world.as_str(),
        batch.scope.as_str(),
        batch.idempotency_key.as_deref().unwrap_or(""),
    ] {
        if serde_json::from_str::<String>(&canonical_json(id)?)? != id {
            return Err(QuantityError::InvalidContract.into());
        }
    }
    if batch.world.is_empty()
        || batch.scope.is_empty()
        || batch
            .idempotency_key
            .as_ref()
            .is_none_or(|id| id.is_empty() || id.len() > 128)
    {
        return Err(QuantityError::InvalidContract.into());
    }
    if engine
        .query_optional(
            r#"SELECT "value" FROM "_norn_meta" WHERE "key"='binding:scope'"#,
            &[],
            |r| r.get::<String>(0),
        )?
        .as_ref()
        != Some(&batch.scope)
    {
        return Err(QuantityError::InvalidContract.into());
    }
    if let QuantityOperation::Reserve { expires_at, .. } = &request.operation {
        to_i64(*expires_at, "quantity expiry").map_err(|_r| QuantityError::InvalidContract)?;
    }
    let canonical = canonical_json(request)?;
    if canonical.len() > MAX_RECORD_BYTES
        || serde_json::from_str::<QuantityRequest>(&canonical)? != *request
    {
        return Err(QuantityError::InvalidContract.into());
    }
    Ok(())
}

fn decode<T: DeserializeOwned>(text: &str) -> Result<T, CellError> {
    if text.len() > MAX_RECORD_BYTES {
        return Err(QuantityError::InvalidContract.into());
    }
    Ok(serde_json::from_str(text)?)
}

fn decode_balance_row(row: &SqlRow) -> Result<(QuantityBalance, i64), CellError> {
    let ver: i64 = row.get(2)?;
    Ok((
        QuantityBalance {
            posted: row.get(0)?,
            held: row.get(1)?,
            version: to_u64(ver, "quantity balance version")?,
        },
        ver,
    ))
}

pub(crate) fn balance<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
    key: &QuantityKey,
) -> Result<QuantityBalance, CellError> {
    Ok(engine.query_optional(
        r#"SELECT "posted", "held", "version" FROM "_norn_quantity_balance" WHERE "world"=?1 AND "ledger"=?2 AND "account"=?3 AND "unit"=?4 AND "layer"=?5"#,
        params![world, ledger, key.account, key.unit, key.layer],
        decode_balance_row,
    )?.map_or_else(QuantityBalance::default, |(b, _)| b))
}

pub(crate) fn reservation<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
    id: &str,
) -> Result<Option<QuantityReservation>, CellError> {
    engine.query_optional(r#"SELECT "record" FROM "_norn_quantity_reservation" WHERE "world"=?1 AND "ledger"=?2 AND "id"=?3"#, params![world, ledger, id], |r| decode(&r.get::<String>(0)?))
}

pub(crate) fn posting<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
    id: &str,
) -> Result<Option<QuantityPosting>, CellError> {
    engine.query_optional(
        r#"SELECT "record", "reverses", "commit_seq", "version" FROM "_norn_quantity_posting" WHERE "world"=?1 AND "ledger"=?2 AND "id"=?3"#,
        params![world, ledger, id],
        |row| {
            let stored: QuantityPosting = decode(&row.get::<String>(0)?)?;
            let (link, commit_i64): (Option<String>, i64) = (row.get(1)?, row.get(2)?);
            let request = transition_request(engine, world, commit_i64, ledger)?;
            let (posting_id, expected_link) = posting_identity(&request).ok_or_else(corrupt)?;
            let receipt = receipt_evidence(engine, world, to_u64(commit_i64, "quantity posting commit")?)?;
            if request.ledger_id != ledger || posting_id != id
                || receipt.quantity_result(ledger).map(|r| r.version) != Some(to_u64(row.get(3)?, "quantity posting version")?)
                || stored.reverses.as_deref() != expected_link || stored.reverses != link
            {
                return Err(corrupt());
            }
            Ok(stored)
        },
    )
}

fn posting_identity(request: &QuantityRequest) -> Option<(&str, Option<&str>)> {
    match &request.operation {
        QuantityOperation::Post { posting_id, .. }
        | QuantityOperation::PostReservation { posting_id, .. } => Some((posting_id, None)),
        QuantityOperation::Reverse {
            original_id,
            posting_id,
        } => Some((posting_id, Some(original_id))),
        QuantityOperation::Define { .. }
        | QuantityOperation::Reserve { .. }
        | QuantityOperation::Void { .. }
        | QuantityOperation::Expire { .. } => None,
    }
}

pub(crate) fn verify_transition_projection<S: SqlEngine>(
    engine: &S,
    world: &str,
    commit_seq: u64,
    request: &QuantityRequest,
) -> Result<(), CellError> {
    let projected = ledger_projection(engine, world, &request.ledger_id)?.ok_or_else(corrupt)?;
    let latest = latest_transition(engine, world, &request.ledger_id)?.ok_or_else(corrupt)?;
    if projected.0 != latest.2
        || (matches!(request.operation, QuantityOperation::Define { .. })
            && projected.3 != to_i64(commit_seq, "quantity commit seq")?)
    {
        return Err(corrupt());
    }
    verify_pack(
        engine,
        world,
        &request.ledger_id,
        projected.3,
        &projected.1,
        &projected.2,
    )?;
    let res_id = match &request.operation {
        QuantityOperation::Reserve { reservation_id, .. }
        | QuantityOperation::PostReservation { reservation_id, .. }
        | QuantityOperation::Void { reservation_id, .. }
        | QuantityOperation::Expire { reservation_id } => Some(reservation_id),
        QuantityOperation::Define { .. }
        | QuantityOperation::Post { .. }
        | QuantityOperation::Reverse { .. } => None,
    };
    if let Some(id) = res_id {
        let state = QuantityState {
            version: projected.0,
            pack: Some(projected.1),
            reservation: Some(
                reservation(engine, world, &request.ledger_id, id)?.ok_or_else(corrupt)?,
            ),
            ..QuantityState::default()
        };
        verify_reservation(engine, world, &request.ledger_id, id, &state)?;
    }
    let Some((id, expected_link)) = posting_identity(request) else {
        return Ok(());
    };
    let stored = posting(engine, world, &request.ledger_id, id)?.ok_or_else(corrupt)?;
    let recorded_at: i64 = engine.query_row(r#"SELECT "commit_seq" FROM "_norn_quantity_posting" WHERE "world"=?1 AND "ledger"=?2 AND "id"=?3"#, params![world, request.ledger_id, id], |r| r.get(0))?;
    if recorded_at != to_i64(commit_seq, "quantity commit seq")?
        || stored.reverses.as_deref() != expected_link
    {
        return Err(corrupt());
    }
    Ok(())
}

fn latest_transition<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
) -> Result<Option<(QuantityRequest, u64, u64)>, CellError> {
    let Some(boundary) = format_boundary(engine)? else {
        return Ok(None);
    };
    engine
        .query_optional(
            LATEST_TRANSITION_SQL,
            params![world, ledger, to_i64(boundary.seq, "quantity boundary")?],
            |r| r.get::<i64>(0),
        )?
        .map(|seq| {
            let req = transition_request(engine, world, seq, ledger)?;
            let receipt = receipt_evidence(engine, world, to_u64(seq, "quantity receipt")?)?;
            Ok((
                req,
                receipt.logical_time,
                receipt.quantity_result(ledger).ok_or_else(corrupt)?.version,
            ))
        })
        .transpose()
}

type LedgerProjection = (
    u64,
    norn_ir::quantity_ledger::LedgerPackIr,
    Vec<String>,
    i64,
);

fn ledger_projection<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
) -> Result<Option<LedgerProjection>, CellError> {
    engine.query_optional(
        r#"SELECT "version", "pack", "unrestricted", "defined_at" FROM "_norn_quantity_ledger" WHERE "world"=?1 AND "ledger"=?2"#,
        params![world, ledger],
        |r| Ok((to_u64(r.get(0)?, "quantity version")?, decode(&r.get::<String>(1)?)?, decode(&r.get::<String>(2)?)?, r.get(3)?)),
    )
}

fn load_verified_ledger_state<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
) -> Result<Option<QuantityState>, CellError> {
    let Some((version, pack, unrestricted_accounts, defined_at)) =
        ledger_projection(engine, world, ledger)?
    else {
        return Ok(None);
    };
    verify_pack(
        engine,
        world,
        ledger,
        defined_at,
        &pack,
        &unrestricted_accounts,
    )?;
    Ok(Some(QuantityState {
        version,
        pack: Some(pack),
        unrestricted_accounts,
        ..QuantityState::default()
    }))
}

fn verified_reversed<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
    original_id: &str,
) -> Result<bool, CellError> {
    let projected: Option<String> = engine.query_optional(r#"SELECT "id" FROM "_norn_quantity_posting" WHERE "world"=?1 AND "ledger"=?2 AND "reverses"=?3"#, params![world, ledger, original_id], |r| r.get(0))?;
    let boundary = format_boundary(engine)?.ok_or_else(corrupt)?;
    let evidence = engine.query(
        REVERSAL_EVIDENCE_SQL,
        params![
            world,
            ledger,
            original_id,
            to_i64(boundary.seq, "quantity boundary")?
        ],
    )?;
    match evidence.as_slice() {
        [] if projected.is_none() => Ok(false),
        [values] => {
            let commit_seq: i64 = SqlRow(values.clone()).get(0)?;
            let request = transition_request(engine, world, commit_seq, ledger)?;
            let Some((id, Some(link))) = posting_identity(&request) else {
                return Err(corrupt());
            };
            if request.ledger_id != ledger
                || link != original_id
                || projected.as_deref() != Some(id)
            {
                return Err(corrupt());
            }
            verify_transition_projection(
                engine,
                world,
                to_u64(commit_seq, "quantity commit seq")?,
                &request,
            )?;
            Ok(true)
        }
        [] | [_, _, ..] => Err(corrupt()),
    }
}

pub(crate) fn version<S: SqlEngine>(db: &S, world: &str, ledger: &str) -> Result<u64, CellError> {
    db.query_optional(
        r#"SELECT "version" FROM "_norn_quantity_ledger" WHERE "world"=?1 AND "ledger"=?2"#,
        params![world, ledger],
        |r| r.get::<i64>(0),
    )?
    .map_or(Ok(0), |v| to_u64(v, "quantity version"))
}

pub(crate) fn balance_versions<S: SqlEngine>(
    engine: &S,
    world: &str,
    request: &QuantityRequest,
) -> Result<Vec<QuantityBalanceVersion>, CellError> {
    if matches!(request.operation, QuantityOperation::Define { .. }) {
        return Ok(Vec::new());
    }
    let state = state(engine, world, request)?;
    norn_kernel::quantity::quantity_balance_keys(request, &state)?
        .into_iter()
        .map(|key| {
            let version = state.balances.get(&key).ok_or_else(corrupt)?.version;
            Ok(QuantityBalanceVersion {
                account: key.account,
                unit: key.unit,
                layer: key.layer,
                version,
            })
        })
        .collect()
}

fn state<S: SqlEngine>(
    engine: &S,
    world: &str,
    request: &QuantityRequest,
) -> Result<QuantityState, CellError> {
    let latest = latest_transition(engine, world, &request.ledger_id)?;
    let mut state =
        load_verified_ledger_state(engine, world, &request.ledger_id)?.unwrap_or_default();
    if latest.as_ref().map(|(_, _, v)| *v) != state.pack.as_ref().map(|_| state.version) {
        return Err(corrupt());
    }
    match &request.operation {
        QuantityOperation::Define { .. } => {}
        QuantityOperation::Post { posting_id, .. } => {
            state.identity_exists =
                posting(engine, world, &request.ledger_id, posting_id)?.is_some();
        }
        QuantityOperation::Reserve { reservation_id, .. } => {
            state.identity_exists =
                reservation(engine, world, &request.ledger_id, reservation_id)?.is_some();
        }
        QuantityOperation::PostReservation {
            reservation_id,
            posting_id,
            ..
        } => {
            state.reservation = reservation(engine, world, &request.ledger_id, reservation_id)?;
            state.identity_exists =
                posting(engine, world, &request.ledger_id, posting_id)?.is_some();
        }
        QuantityOperation::Void { reservation_id, .. }
        | QuantityOperation::Expire { reservation_id } => {
            state.reservation = reservation(engine, world, &request.ledger_id, reservation_id)?;
        }
        QuantityOperation::Reverse {
            original_id,
            posting_id,
        } => {
            let original = posting(engine, world, &request.ledger_id, original_id)?;
            if let Some(orig) = original.as_ref().filter(|p| p.reverses.is_none()) {
                verify_original(
                    engine,
                    world,
                    &request.ledger_id,
                    original_id,
                    state.version,
                    orig,
                )?;
            }
            state.identity_exists =
                posting(engine, world, &request.ledger_id, posting_id)?.is_some();
            state.original = match (
                original,
                verified_reversed(engine, world, &request.ledger_id, original_id)?,
            ) {
                (None, false) => OriginalPostingState::Absent,
                (None, true) => return Err(corrupt()),
                (Some(p), false) => OriginalPostingState::Active(p),
                (Some(p), true) => OriginalPostingState::AlreadyReversed(p),
            };
        }
    }
    if let QuantityOperation::PostReservation { reservation_id, .. }
    | QuantityOperation::Void { reservation_id, .. }
    | QuantityOperation::Expire { reservation_id } = &request.operation
    {
        verify_reservation(engine, world, &request.ledger_id, reservation_id, &state)?;
    }
    preflight_quantity(request, &state)?;
    let mut touched = quantity_legs(request, &state)?;
    if let Some(res) = &state.reservation {
        touched.extend(res.remaining.clone());
    }
    for leg in touched {
        let key = QuantityKey {
            account: leg.account_id,
            unit: leg.unit_id,
            layer: leg.layer,
        };
        if let std::collections::btree_map::Entry::Vacant(e) = state.balances.entry(key) {
            let current = verified_balance(
                engine,
                world,
                &request.ledger_id,
                e.key(),
                state.version,
                false,
            )?;
            e.insert(current);
        }
    }
    Ok(state)
}

struct PlannedQuantityStep<'a> {
    request: &'a QuantityRequest,
    plan: QuantityPlan,
}

pub(crate) struct PlannedQuantityBatch<'a, S> {
    engine: &'a S,
    batch: &'a CommitBatch,
    steps: Vec<PlannedQuantityStep<'a>>,
}

pub(crate) struct AppliedQuantityBatch {
    results: crate::store::QuantityBatch<QuantityResult>,
    expiry_timers: Vec<String>,
}

impl AppliedQuantityBatch {
    pub(crate) fn into_parts(self) -> (crate::store::QuantityBatch<QuantityResult>, Vec<String>) {
        (self.results, self.expiry_timers)
    }
}

fn plan_request<S: SqlEngine>(
    engine: &S,
    world: &str,
    logical_time: u64,
    request: &QuantityRequest,
) -> Result<QuantityPlan, CellError> {
    Ok(prepare_quantity(
        request,
        &state(engine, world, request)?,
        logical_time,
    )?)
}

pub(crate) fn plan_batch<'a, S: SqlEngine>(
    engine: &'a S,
    batch: &'a CommitBatch,
) -> Result<Option<PlannedQuantityBatch<'a, S>>, CellError> {
    let Some(requests) = batch.quantity.as_ref() else {
        return Ok(None);
    };
    check_batch_eligibility(requests)?;
    let steps = requests
        .iter()
        .map(|request| {
            let plan = plan_request(engine, &batch.world, batch.logical_time, request)?;
            Ok(PlannedQuantityStep { request, plan })
        })
        .collect::<Result<Vec<_>, CellError>>()?;
    Ok(Some(PlannedQuantityBatch {
        engine,
        batch,
        steps,
    }))
}

pub(crate) fn apply<S: SqlEngine>(
    planned: PlannedQuantityBatch<'_, S>,
    commit_seq: u64,
) -> Result<AppliedQuantityBatch, CellError> {
    let PlannedQuantityBatch {
        engine,
        batch,
        steps,
    } = planned;
    let seq = to_i64(commit_seq, "quantity commit seq")?;
    let mut results = Vec::with_capacity(steps.len());
    let mut expiry_timers = Vec::new();
    for PlannedQuantityStep { request, plan } in steps {
        let version = to_i64(plan.version(), "quantity version")?;
        if let QuantityOperation::Define {
            pack,
            unrestricted_accounts,
            ..
        } = &request.operation
        {
            engine.execute(
                r#"INSERT INTO "_norn_quantity_ledger" ("world", "ledger", "version", "pack", "unrestricted", "defined_at") VALUES (?1,?2,?3,?4,?5,?6)"#,
                params![batch.world, request.ledger_id, version, canonical_json(pack)?, canonical_json(unrestricted_accounts)?, seq],
            )?;
        } else {
            engine.execute(
                r#"UPDATE "_norn_quantity_ledger" SET "version"=?3 WHERE "world"=?1 AND "ledger"=?2"#,
                params![batch.world, request.ledger_id, version],
            )?;
        }
        for (key, val) in plan.balances() {
            let bv = to_i64(val.version, "quantity balance version")?;
            engine.execute(
                r#"INSERT INTO "_norn_quantity_balance" ("world","ledger","account","unit","layer","posted","held","version") VALUES (?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT ("world","ledger","account","unit","layer") DO UPDATE SET "posted"=excluded."posted", "held"=excluded."held", "version"=excluded."version""#,
                params![batch.world, request.ledger_id, key.account, key.unit, key.layer, val.posted, val.held, bv],
            )?;
            engine.execute(
                r#"INSERT INTO "_norn_quantity_history" ("world","ledger","account","unit","layer","posted","held","version","commit_seq") VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)"#,
                params![batch.world, request.ledger_id, key.account, key.unit, key.layer, val.posted, val.held, bv, seq],
            )?;
        }
        if let Some((id, res)) = plan.reservation() {
            if matches!(request.operation, QuantityOperation::Reserve { .. }) {
                engine.execute(r#"INSERT INTO "_norn_quantity_reservation" ("world","ledger","id","record","version","commit_seq","created_at") VALUES (?1,?2,?3,?4,?5,?6,?7)"#, params![batch.world, request.ledger_id, id, canonical_json(res)?, version, seq, seq])?;
            } else {
                engine.execute(r#"UPDATE "_norn_quantity_reservation" SET "record"=?4, "version"=?5, "commit_seq"=?6 WHERE "world"=?1 AND "ledger"=?2 AND "id"=?3"#, params![batch.world, request.ledger_id, id, canonical_json(res)?, version, seq])?;
            }
            let timer_id = expiry_timer_id(&batch.world, &request.ledger_id, id)?;
            if res.status.is_open() {
                engine.execute(
                    r#"INSERT INTO "_norn_timer" ("timer_id","due","timer","commit_seq") VALUES (?1,?2,?3,?4) ON CONFLICT ("timer_id") DO UPDATE SET "due"=excluded."due", "timer"=excluded."timer", "commit_seq"=excluded."commit_seq""#,
                    params![timer_id, to_i64(res.expires_at, "quantity expiry")?, canonical_json(&expiry_timer(&batch.world, &request.ledger_id, id, res.expires_at)?)?, seq],
                )?;
                expiry_timers.push(timer_id);
            } else {
                engine.execute(
                    r#"DELETE FROM "_norn_timer" WHERE "timer_id"=?1"#,
                    params![timer_id],
                )?;
            }
        }
        if let Some((id, p)) = plan.posting() {
            engine.execute(r#"INSERT INTO "_norn_quantity_posting" ("world","ledger","id","record","reverses","version","commit_seq") VALUES (?1,?2,?3,?4,?5,?6,?7)"#, params![batch.world, request.ledger_id, id, canonical_json(p)?, p.reverses.as_deref(), version, seq])?;
        }
        results.push(plan.into_result());
    }
    Ok(AppliedQuantityBatch {
        results: crate::store::QuantityBatch(results),
        expiry_timers,
    })
}

pub(crate) fn verify_replay<S: SqlEngine>(
    engine: &S,
    batch: &CommitBatch,
    requests: &crate::store::QuantityBatch<QuantityRequest>,
) -> Result<(), CellError> {
    for request in requests.iter() {
        clock_floor(engine)?;
        let current =
            ledger_projection(engine, &batch.world, &request.ledger_id)?.ok_or_else(corrupt)?;
        let latest =
            latest_transition(engine, &batch.world, &request.ledger_id)?.ok_or_else(corrupt)?;
        if latest.2 != current.0 {
            return Err(corrupt());
        }
        let mut state = load_verified_ledger_state(engine, &batch.world, &request.ledger_id)?
            .ok_or_else(corrupt)?;
        let key = batch.idempotency_key.as_deref().ok_or_else(corrupt)?;
        let prior = crate::read::receipt_by_key(engine, &batch.world, key)?.ok_or_else(corrupt)?;
        if receipt_evidence(engine, &batch.world, prior.body.commit_seq)? != prior.body
            || prior
                .body
                .quantity
                .as_ref()
                .is_none_or(|reqs| !reqs.iter().any(|p| p == request))
        {
            return Err(corrupt());
        }
        let result = prior
            .body
            .quantity_result(&request.ledger_id)
            .ok_or_else(corrupt)?;
        if let Some((id, exp)) = &result.posting
            && posting(engine, &batch.world, &request.ledger_id, id)?.as_ref() != Some(exp)
        {
            return Err(corrupt());
        }
        if let Some((id, _)) = &result.reservation {
            state.reservation = Some(
                reservation(engine, &batch.world, &request.ledger_id, id)?.ok_or_else(corrupt)?,
            );
            verify_reservation(engine, &batch.world, &request.ledger_id, id, &state)?;
        }
        for key in &result.balance_keys {
            verified_balance(
                engine,
                &batch.world,
                &request.ledger_id,
                key,
                state.version,
                true,
            )?;
        }
    }
    Ok(())
}

fn verify_pack<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
    defined_at: i64,
    pack: &norn_ir::quantity_ledger::LedgerPackIr,
    unrestricted: &[String],
) -> Result<(), CellError> {
    let event = transition_request(engine, world, defined_at, ledger)?;
    if let QuantityOperation::Define {
        pack: original,
        unrestricted_accounts,
        ..
    } = event.operation
        && event.ledger_id == ledger
        && &original == pack
        && unrestricted_accounts == unrestricted
    {
        return Ok(());
    }
    Err(corrupt())
}

fn verified_balance<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
    key: &QuantityKey,
    ledger_version: u64,
    require_head: bool,
) -> Result<QuantityBalance, CellError> {
    let args = params![world, ledger, key.account, key.unit, key.layer];
    let head = engine.query_optional(r#"SELECT "posted", "held", "version" FROM "_norn_quantity_balance" WHERE "world"=?1 AND "ledger"=?2 AND "account"=?3 AND "unit"=?4 AND "layer"=?5"#, args, decode_balance_row)?;
    let history = engine.query_optional(r#"SELECT "posted", "held", "version" FROM "_norn_quantity_history" WHERE "world"=?1 AND "ledger"=?2 AND "account"=?3 AND "unit"=?4 AND "layer"=?5 ORDER BY "version" DESC LIMIT 1"#, args, decode_balance_row)?;
    match (head, history) {
        (Some(head), Some(history))
            if head == history && to_u64(head.1, "quantity head version")? <= ledger_version =>
        {
            Ok(head.0)
        }
        (None, None) if !require_head => Ok(QuantityBalance::default()),
        (Some(_) | None, Some(_) | None) => Err(corrupt()),
    }
}

fn transition_request<S: SqlEngine>(
    engine: &S,
    world: &str,
    commit_seq: i64,
    ledger: &str,
) -> Result<QuantityRequest, CellError> {
    transition_requests(engine, world, commit_seq)?
        .into_iter()
        .find(|r| r.ledger_id == ledger)
        .ok_or_else(corrupt)
}

fn transition_requests<S: SqlEngine>(
    engine: &S,
    world: &str,
    commit_seq: i64,
) -> Result<Vec<QuantityRequest>, CellError> {
    let receipt = receipt_evidence(engine, world, to_u64(commit_seq, "quantity commit seq")?)?;
    let requests = receipt.quantity_requests();
    let count = u64::try_from(requests.len()).map_err(|_r| corrupt())?;
    if count == 0 || count > 100 || receipt.event_count < count {
        return Err(corrupt());
    }
    let start = receipt
        .first_event_seq
        .checked_add(receipt.event_count)
        .and_then(|end| end.checked_sub(count))
        .ok_or_else(corrupt)?;
    let mut previous = None;
    for (index, request) in requests.iter().enumerate() {
        let seq = start
            .checked_add(u64::try_from(index).map_err(|_r| corrupt())?)
            .ok_or_else(corrupt)?;
        let (event_raw, prev, hash): (String, String, String) = engine.query_optional(
            r#"SELECT "event", "prev_hash", "hash" FROM "_norn_ledger" WHERE "seq"=?1 AND "commit_seq"=?2 AND "world"=?3"#,
            params![to_i64(seq, "quantity transition seq")?, commit_seq, world],
            |r| Ok((crate::compression::decode_payload(engine, r.get_ref(0)?)?, r.get(1)?, r.get(2)?)),
        )?.ok_or_else(corrupt)?;
        let event = norn_ir::RuntimeValue::from_json_text(&event_raw)?;
        if event != transition_event(request)?
            || previous.as_ref().is_some_and(|p| p != &prev)
            || !crate::fork_evidence::receipt_entry_hash_ok(&receipt, seq, &event, &prev, &hash)?
        {
            return Err(corrupt());
        }
        previous = Some(hash);
    }
    if previous.as_ref() != Some(&receipt.ledger_head) {
        return Err(corrupt());
    }
    Ok(requests.to_vec())
}

fn verify_reservation<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
    id: &str,
    state: &QuantityState,
) -> Result<(), CellError> {
    let Some(res) = &state.reservation else {
        return Ok(());
    };
    let (created_at, updated_at, recorded_version) = engine.query_row(
        r#"SELECT "created_at", "commit_seq", "version" FROM "_norn_quantity_reservation" WHERE "world"=?1 AND "ledger"=?2 AND "id"=?3"#,
        params![world, ledger, id],
        |r| Ok((r.get::<i64>(0)?, r.get::<i64>(1)?, to_u64(r.get(2)?, "quantity reservation version")?)),
    )?;
    let original = transition_request(engine, world, created_at, ledger)?;
    let QuantityOperation::Reserve {
        reservation_id,
        expires_at,
        ..
    } = &original.operation
    else {
        return Err(corrupt());
    };
    if original.ledger_id != ledger
        || reservation_id != id
        || *expires_at != res.expires_at
        || quantity_legs(&original, state)? != res.legs
    {
        return Err(corrupt());
    }
    let latest = receipt_evidence(
        engine,
        world,
        to_u64(updated_at, "quantity reservation commit")?,
    )?;
    if recorded_version > state.version
        || latest.quantity_result(ledger).is_none_or(|r| {
            r.version != recorded_version
                || r.reservation.as_ref() != Some(&(id.to_owned(), res.clone()))
        })
    {
        return Err(corrupt());
    }
    Ok(())
}

fn verify_original<S: SqlEngine>(
    engine: &S,
    world: &str,
    ledger: &str,
    id: &str,
    ledger_version: u64,
    original: &QuantityPosting,
) -> Result<(), CellError> {
    let (commit_seq, recorded_version) = engine.query_row(
        r#"SELECT "commit_seq", "version" FROM "_norn_quantity_posting" WHERE "world"=?1 AND "ledger"=?2 AND "id"=?3"#,
        params![world, ledger, id],
        |r| Ok((r.get::<i64>(0)?, to_u64(r.get(1)?, "quantity posting version")?)),
    )?;
    if transition_request(engine, world, commit_seq, ledger)?.ledger_id != ledger {
        return Err(corrupt());
    }
    let receipt = receipt_evidence(
        engine,
        world,
        to_u64(commit_seq, "quantity posting commit")?,
    )?;
    let result = receipt.quantity_result(ledger).ok_or_else(corrupt)?;
    if result.version != recorded_version
        || recorded_version > ledger_version
        || original.reverses.is_some()
        || result.posting.as_ref() != Some(&(id.to_owned(), original.clone()))
    {
        return Err(corrupt());
    }
    Ok(())
}
