use norn_ir::RuntimeValue as Value;
use norn_ir::canonical::HashProfile;
use norn_ir::cell_id::CellId;
use norn_kernel::CommandId;
use norn_kernel::world::outbox::{OperationKey, OutboxState, Queue};
use norn_kernel::world::outbox_ledger::{
    ApplyStatus, DispatchProof, OperationLedger, OutboxDigest, OutboxLedgerRefusal, OutboxRecord,
    OutboxRecordKind, OutcomeEvidence, ProviderDedupContract, ReconciliationDecision,
};

use crate::codec::canonical_json;
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::outbox_generations::RestoreFence;
use crate::read::{RunRecord, to_i64, to_u64};
use crate::store::OutboxCommand;
use crate::system::OUTBOX_RECORD;

const LOCAL_FALLBACK_CELL_ID: &str = "00000000000000000000000000000000";

pub(crate) const DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_outbox_record" (
  "command_id" TEXT NOT NULL, "epoch" INTEGER NOT NULL, "seq" INTEGER NOT NULL,
  "generation" INTEGER NOT NULL, "record" TEXT NOT NULL,
  PRIMARY KEY ("command_id", "epoch", "seq")
)"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnqueueAction {
    Noop,
    InsertNew,
    ReplaceInPlace,
}

fn refused_err(command_id: &str, generation: u64, refusal: OutboxLedgerRefusal) -> CellError {
    CellError::OutboxLedgerRefused {
        command_id: command_id.to_owned(),
        generation,
        refusal,
    }
}

pub(crate) fn operation_key_for_cell(
    cell_id: Option<&CellId>,
    command_id: &str,
) -> Result<OperationKey, CellError> {
    let fallback = CellId::try_from(LOCAL_FALLBACK_CELL_ID.to_owned())
        .map_err(|r| CellError::Encoding(r.to_owned()))?;
    OperationKey::derive(
        cell_id.unwrap_or(&fallback),
        &CommandId(command_id.to_owned()),
    )
    .map_err(CellError::Encoding)
}

fn digest_str(canonical: &str) -> Result<OutboxDigest, CellError> {
    let hex = HashProfile::Norn1.hash_canonical_bytes(canonical.as_bytes());
    OutboxDigest::from_hex(&hex)
        .ok_or_else(|| CellError::Encoding(format!("invalid outbox digest hex: {hex}")))
}

pub(crate) fn payload_digest(command: &Value) -> Result<OutboxDigest, CellError> {
    let canonical = match command {
        Value::Object(map) => {
            let mut m = map.clone();
            for k in ["generation", "idempotency_key", "idempotencyKey"] {
                m.remove(k);
            }
            canonical_json(&Value::Object(m))?
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            canonical_json(command)?
        }
    };
    digest_str(&canonical)
}

pub(crate) fn outcome_digest(outcome: &Value) -> Result<OutboxDigest, CellError> {
    digest_str(&canonical_json(outcome)?)
}

fn dedup_contract(command: &Value) -> Result<ProviderDedupContract, CellError> {
    let (val, strict) = match command.get("dedupContract") {
        Some(top) => (top, true),
        None => match command.get("payload").and_then(|p| p.get("dedupContract")) {
            Some(nested) => (nested, false),
            None => return Ok(ProviderDedupContract::None),
        },
    };
    match val {
        Value::String(t) if t == "operationKeyIdempotent" => {
            Ok(ProviderDedupContract::OperationKeyIdempotent)
        }
        Value::String(t) if t == "none" => Ok(ProviderDedupContract::None),
        Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_)
            if strict =>
        {
            Err(CellError::Encoding(
                "unknown outbox dedupContract value".to_owned(),
            ))
        }
        Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_) => Ok(ProviderDedupContract::None),
    }
}

#[must_use]
pub(crate) fn outcome_is_ok(outcome: &Value) -> bool {
    if let Some(ok) = outcome.get("ok").and_then(Value::as_bool) {
        return ok;
    }
    if outcome
        .get("error")
        .is_some_and(|e| !e.is_null() && e != &Value::Bool(false))
    {
        return false;
    }
    !outcome
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| matches!(s, "failed" | "error" | "rejected" | "denied"))
}

fn load_epochs<E: SqlEngine>(
    conn: &E,
    command_id: &str,
) -> Result<Vec<(u64, Vec<OutboxRecord>)>, CellError> {
    let rows = conn.query(
        &format!("SELECT \"epoch\",\"seq\",\"generation\",\"record\" FROM \"{OUTBOX_RECORD}\" WHERE \"command_id\"=?1 ORDER BY \"epoch\",\"seq\""),
        params![command_id],
    )?;
    let corrupt = |reason: String| CellError::LedgerCorrupt { seq: 0, reason };
    let (mut epochs, mut exp_seq): (Vec<(u64, Vec<OutboxRecord>)>, u64) = (Vec::new(), 1);
    for values in rows {
        let r = SqlRow(values);
        let (ep, seq, col_gen) = (
            to_u64(r.get::<i64>(0)?, "outbox epoch")?,
            to_u64(r.get::<i64>(1)?, "outbox record seq")?,
            to_u64(r.get::<i64>(2)?, "generation")?,
        );
        let rec: OutboxRecord = serde_json::from_str(&r.get::<String>(3)?)?;
        if col_gen != rec.generation {
            return Err(corrupt(format!(
                "outbox record generation mismatch: {col_gen} != {}",
                rec.generation
            )));
        }
        match epochs.last_mut() {
            Some((cur, list)) if *cur == ep => {
                if seq != exp_seq {
                    return Err(corrupt(format!(
                        "outbox seq gap in epoch {ep}: expected {exp_seq}, got {seq}"
                    )));
                }
                list.push(rec);
                exp_seq = seq
                    .checked_add(1)
                    .ok_or(CellError::OutOfRange("outbox record seq"))?;
            }
            last => {
                let exp_ep = match last {
                    Some((cur, _)) => cur
                        .checked_add(1)
                        .ok_or(CellError::OutOfRange("outbox epoch"))?,
                    None => 0,
                };
                if ep != exp_ep || seq != 1 {
                    return Err(corrupt(format!(
                        "outbox epoch/seq discontinuity: expected ({exp_ep}, 1), got ({ep}, {seq})"
                    )));
                }
                epochs.push((ep, vec![rec]));
                exp_seq = 2;
            }
        }
    }
    Ok(epochs)
}

fn replay_records(records: &[OutboxRecord]) -> Result<OperationLedger, CellError> {
    OperationLedger::replay(records).map_err(|e| CellError::LedgerCorrupt {
        seq: 0,
        reason: format!("outbox ledger replay failed: {e}"),
    })
}

fn replay_with_fence(
    records: &[OutboxRecord],
    fence: RestoreFence,
) -> Result<(OperationLedger, Option<OutboxRecord>), CellError> {
    let mut ledger = replay_records(records)?;
    if let RestoreFence::FencedAt { generation: f } = fence
        && !ledger.is_terminal()
        && ledger.fence().is_none_or(|e| e < f)
        && fence.blocks(ledger.active_generation())
    {
        let rec = OutboxRecord {
            operation: ledger.operation(),
            generation: ledger.active_generation(),
            kind: OutboxRecordKind::RestoreFenced {
                commit_seq: ledger.active().enqueue_commit_seq,
            },
        };
        ledger.apply(&rec).map_err(|e| CellError::LedgerCorrupt {
            seq: 0,
            reason: format!("failed to apply restore fence: {e}"),
        })?;
        return Ok((ledger, Some(rec)));
    }
    Ok((ledger, None))
}

fn append_record<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    epoch: u64,
    record: &OutboxRecord,
) -> Result<(), CellError> {
    let ep = to_i64(epoch, "outbox epoch")?;
    let max_seq: i64 = conn.query_row(&format!("SELECT COALESCE(MAX(\"seq\"),0) FROM \"{OUTBOX_RECORD}\" WHERE \"command_id\"=?1 AND \"epoch\"=?2"), params![command_id, ep], |r| r.get(0))?;
    let next_seq = to_u64(max_seq, "outbox record seq")?
        .checked_add(1)
        .ok_or(CellError::OutOfRange("outbox record seq"))?;
    conn.execute(
        &format!("INSERT INTO \"{OUTBOX_RECORD}\" (\"command_id\",\"epoch\",\"seq\",\"generation\",\"record\") VALUES (?1,?2,?3,?4,?5)"),
        params![command_id, ep, to_i64(next_seq, "outbox record seq")?, to_i64(record.generation, "generation")?, canonical_json(record)?],
    )
}

fn apply_and_append<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    epoch: u64,
    ledger: &mut OperationLedger,
    pending_fence: Option<OutboxRecord>,
    record: &OutboxRecord,
) -> Result<ApplyStatus, CellError> {
    let status = ledger
        .apply(record)
        .map_err(|r| refused_err(command_id, record.generation, r))?;
    if status == ApplyStatus::Applied {
        if let Some(f) = pending_fence {
            append_record(conn, command_id, epoch, &f)?;
        }
        append_record(conn, command_id, epoch, record)?;
    }
    Ok(status)
}

fn load_latest_ledger<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    fence: RestoreFence,
) -> Result<Option<(u64, OperationLedger, Option<OutboxRecord>)>, CellError> {
    let epochs = load_epochs(conn, command_id)?;
    let Some((ep, recs)) = epochs.last() else {
        return Ok(None);
    };
    let (ledger, pending_fence) = replay_with_fence(recs, fence)?;
    Ok(Some((*ep, ledger, pending_fence)))
}

fn apply_latest<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    fence: RestoreFence,
    include_pending_fence: bool,
    missing_refusal: OutboxLedgerRefusal,
    make_kind: impl FnOnce(&OperationLedger) -> Result<OutboxRecordKind, CellError>,
) -> Result<(ApplyStatus, OperationLedger), CellError> {
    let Some((ep, mut ledger, pending_fence)) = load_latest_ledger(conn, command_id, fence)? else {
        return Err(refused_err(command_id, generation, missing_refusal));
    };
    let rec = OutboxRecord {
        operation: ledger.operation(),
        generation,
        kind: make_kind(&ledger)?,
    };
    let status = apply_and_append(
        conn,
        command_id,
        ep,
        &mut ledger,
        include_pending_fence.then_some(pending_fence).flatten(),
        &rec,
    )?;
    Ok((status, ledger))
}

fn apply_in_generation_epoch<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    fence: RestoreFence,
    include_pending_fence: bool,
    make_record: impl FnOnce(&OperationLedger) -> OutboxRecord,
) -> Result<(ApplyStatus, bool, OperationLedger), CellError> {
    let epochs = load_epochs(conn, command_id)?;
    let Some((last_ep, _)) = epochs.last() else {
        return Err(refused_err(
            command_id,
            generation,
            OutboxLedgerRefusal::UnknownGeneration,
        ));
    };
    for (ep, recs) in epochs.iter().rev() {
        let is_latest = *ep == *last_ep;
        let (mut ledger, pending_fence) = if is_latest {
            replay_with_fence(recs, fence)?
        } else {
            (replay_records(recs)?, None)
        };
        if ledger.generation(generation).is_none() {
            continue;
        }
        let rec = make_record(&ledger);
        let status = apply_and_append(
            conn,
            command_id,
            *ep,
            &mut ledger,
            include_pending_fence.then_some(pending_fence).flatten(),
            &rec,
        )?;
        return Ok((status, is_latest, ledger));
    }
    Err(refused_err(
        command_id,
        generation,
        OutboxLedgerRefusal::UnknownGeneration,
    ))
}

pub(crate) fn load_active_ledger<E: SqlEngine>(
    conn: &E,
    command_id: &str,
) -> Result<Option<OperationLedger>, CellError> {
    Ok(
        load_latest_ledger(conn, command_id, RestoreFence::load(conn, command_id)?)?
            .map(|(_, l, _)| l),
    )
}

pub(crate) fn record_enqueue<E: SqlEngine>(
    conn: &E,
    command: &OutboxCommand,
    queue: Queue,
    commit_seq: u64,
) -> Result<EnqueueAction, CellError> {
    let record = OutboxRecord {
        operation: operation_key_for_cell(
            crate::cell_identity::read(conn)?.as_ref(),
            &command.command_id,
        )?,
        generation: command.generation,
        kind: OutboxRecordKind::Requested {
            queue,
            payload_digest: payload_digest(&command.command)?,
            dedup_contract: dedup_contract(&command.command)?,
            commit_seq,
        },
    };
    let refused = |reason: String| CellError::OutboxReissueRefused {
        command_id: command.command_id.clone(),
        generation: command.generation,
        reason,
    };
    let epochs = load_epochs(conn, &command.command_id)?;
    if epochs.is_empty() {
        let _ = OperationLedger::start(&record).map_err(|e| refused(e.to_string()))?;
        append_record(conn, &command.command_id, 0, &record)?;
        return Ok(EnqueueAction::InsertNew);
    }
    for (_, recs) in &epochs {
        let mut ledger = replay_records(recs)?;
        if ledger.generation(command.generation).is_some() {
            return match ledger.apply(&record) {
                Ok(ApplyStatus::IdempotentDuplicate) => Ok(EnqueueAction::Noop),
                Ok(ApplyStatus::Applied) => Err(refused("unexpected duplicate state".to_owned())),
                Err(e) => Err(refused(e.to_string())),
            };
        }
    }
    let (last_ep, last_recs) = epochs
        .last()
        .ok_or_else(|| refused("missing outbox epoch".to_owned()))?;
    let (mut ledger, _) =
        replay_with_fence(last_recs, RestoreFence::load(conn, &command.command_id)?)?;
    if command.generation < ledger.active_generation() {
        return Ok(EnqueueAction::Noop);
    }
    if ledger.active().consumed_commit_seq().is_some() && ledger.compensation().is_none() {
        if ledger.queue() == Queue::External {
            return Err(refused(OutboxLedgerRefusal::Terminal.to_string()));
        }
        if queue != ledger.queue() {
            return Err(refused(OutboxLedgerRefusal::QueueChanged.to_string()));
        }
        let next_ep = last_ep
            .checked_add(1)
            .ok_or(CellError::OutOfRange("outbox epoch"))?;
        let _ = OperationLedger::start(&record).map_err(|e| refused(e.to_string()))?;
        append_record(conn, &command.command_id, next_ep, &record)?;
        return Ok(EnqueueAction::InsertNew);
    }
    match ledger.apply(&record) {
        Ok(ApplyStatus::Applied) => {
            append_record(conn, &command.command_id, *last_ep, &record)?;
            Ok(EnqueueAction::ReplaceInPlace)
        }
        Ok(ApplyStatus::IdempotentDuplicate) => Ok(EnqueueAction::Noop),
        Err(e) => Err(refused(e.to_string())),
    }
}

pub(crate) fn record_dispatched<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    claim_commit_seq: u64,
) -> Result<DispatchProof, CellError> {
    let Some((ep, mut ledger, _)) =
        load_latest_ledger(conn, command_id, RestoreFence::load(conn, command_id)?)?
    else {
        return Err(CellError::PerformClaimNotPending {
            command_id: command_id.to_owned(),
            generation,
        });
    };
    let rec = OutboxRecord {
        operation: ledger.operation(),
        generation,
        kind: OutboxRecordKind::Dispatched { claim_commit_seq },
    };
    match ledger.apply(&rec) {
        Ok(ApplyStatus::Applied) => {
            append_record(conn, command_id, ep, &rec)?;
            Ok(DispatchProof {
                operation: ledger.operation(),
                generation,
                claim_commit_seq,
            })
        }
        Ok(ApplyStatus::IdempotentDuplicate) | Err(OutboxLedgerRefusal::AlreadyClaimed) => {
            Err(CellError::PerformAlreadyClaimed {
                command_id: command_id.to_owned(),
                generation,
            })
        }
        Err(r) => Err(refused_err(command_id, generation, r)),
    }
}

pub(crate) fn record_active_outcome<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    outcome: &Value,
) -> Result<ApplyStatus, CellError> {
    let fence = RestoreFence::load(conn, command_id)?;
    let (status, _) = apply_latest(
        conn,
        command_id,
        generation,
        fence,
        false,
        OutboxLedgerRefusal::NotInitialized,
        |l| {
            let (evidence, commit_seq) = l.active().dispatch().map_or_else(
                || (OutcomeEvidence::Resolved, l.active().enqueue_commit_seq),
                |proof| {
                    (
                        OutcomeEvidence::DispatchProof { proof },
                        proof.claim_commit_seq,
                    )
                },
            );
            Ok(OutboxRecordKind::Outcome {
                evidence,
                ok: outcome_is_ok(outcome),
                outcome_digest: outcome_digest(outcome)?,
                commit_seq,
            })
        },
    )?;
    Ok(status)
}

pub(crate) fn record_outcome_with_proof<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    proof: DispatchProof,
    ok: bool,
    outcome: &Value,
) -> Result<bool, CellError> {
    let (fence, digest) = (
        RestoreFence::load(conn, command_id)?,
        outcome_digest(outcome)?,
    );
    let (status, is_latest, ledger) =
        apply_in_generation_epoch(conn, command_id, proof.generation, fence, false, |_| {
            OutboxRecord {
                operation: proof.operation,
                generation: proof.generation,
                kind: OutboxRecordKind::Outcome {
                    evidence: OutcomeEvidence::DispatchProof { proof },
                    ok,
                    outcome_digest: digest,
                    commit_seq: proof.claim_commit_seq,
                },
            }
        })?;
    Ok(status == ApplyStatus::Applied
        && is_latest
        && proof.generation == ledger.active_generation()
        && !ledger.is_terminal())
}

pub(crate) fn record_consumed<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    commit_seq: u64,
) -> Result<(), CellError> {
    let fence = RestoreFence::load(conn, command_id)?;
    let _ = apply_latest(
        conn,
        command_id,
        generation,
        fence,
        false,
        OutboxLedgerRefusal::NotInitialized,
        |_| Ok(OutboxRecordKind::Consumed { commit_seq }),
    )?;
    Ok(())
}

#[cfg(feature = "native")]
pub(crate) fn record_restore_fence<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    commit_seq: u64,
) -> Result<(), CellError> {
    let Some((ep, mut ledger, _)) = load_latest_ledger(conn, command_id, RestoreFence::Unfenced)?
    else {
        return Ok(());
    };
    let rec = OutboxRecord {
        operation: ledger.operation(),
        generation,
        kind: OutboxRecordKind::RestoreFenced { commit_seq },
    };
    let _ = apply_and_append(conn, command_id, ep, &mut ledger, None, &rec)?;
    Ok(())
}

pub(crate) fn record_reconciliation<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    decision: ReconciliationDecision,
    commit_seq: u64,
    recorded_fence: RestoreFence,
) -> Result<bool, CellError> {
    let fence = RestoreFence::load(conn, command_id)?.or(recorded_fence);
    let (_, is_latest, ledger) =
        apply_in_generation_epoch(conn, command_id, generation, fence, true, |l| {
            OutboxRecord {
                operation: l.operation(),
                generation,
                kind: OutboxRecordKind::Reconciliation {
                    decision,
                    commit_seq,
                },
            }
        })?;
    Ok(is_latest && generation == ledger.active_generation())
}

pub(crate) fn record_external<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    recorded_fence: RestoreFence,
    make_kind: impl FnOnce(&OperationLedger) -> OutboxRecordKind,
) -> Result<OperationLedger, CellError> {
    let fence = RestoreFence::load(conn, command_id)?.or(recorded_fence);
    let (status, ledger) = apply_latest(
        conn,
        command_id,
        generation,
        fence,
        true,
        OutboxLedgerRefusal::UnknownGeneration,
        |ledger| Ok(make_kind(ledger)),
    )?;
    match status {
        ApplyStatus::Applied => Ok(ledger),
        ApplyStatus::IdempotentDuplicate => Err(refused_err(
            command_id,
            generation,
            OutboxLedgerRefusal::NotPending,
        )),
    }
}

pub(crate) fn record_compensation<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    ok: bool,
    commit_seq: u64,
    recorded_fence: RestoreFence,
) -> Result<bool, CellError> {
    let fence = RestoreFence::load(conn, command_id)?.or(recorded_fence);
    let (_, ledger) = apply_latest(
        conn,
        command_id,
        generation,
        fence,
        true,
        OutboxLedgerRefusal::UnknownGeneration,
        |_| Ok(OutboxRecordKind::Compensation { ok, commit_seq }),
    )?;
    Ok(matches!(
        ledger.head_projection().state,
        OutboxState::Compensated
    ))
}

pub(crate) fn pending_late_dispatch_proof<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
) -> Result<Option<DispatchProof>, CellError> {
    let epochs = load_epochs(conn, command_id)?;
    let Some((last_ep, _)) = epochs.last() else {
        return Ok(None);
    };
    for (ep, recs) in epochs.iter().rev() {
        let ledger = replay_records(recs)?;
        let Some(g) = ledger.generation(generation) else {
            continue;
        };
        return Ok(((*ep < *last_ep || generation < ledger.active_generation())
            && g.outcome().is_none())
        .then(|| g.dispatch())
        .flatten());
    }
    Ok(None)
}

pub(crate) fn restore_consumed_runs<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    active_gen: u64,
    runs: &[RunRecord],
    include_active: bool,
) -> Result<(), CellError> {
    for run in runs.iter().filter(|r| r.attempt == 1) {
        if run.generation < active_gen {
            if let Some(proof) = pending_late_dispatch_proof(conn, command_id, run.generation)? {
                let _recorded = record_outcome_with_proof(
                    conn,
                    command_id,
                    proof,
                    outcome_is_ok(&run.outcome),
                    &run.outcome,
                );
            }
        } else if include_active && run.generation == active_gen {
            let _ = record_active_outcome(conn, command_id, run.generation, &run.outcome)?;
        }
    }
    Ok(())
}
