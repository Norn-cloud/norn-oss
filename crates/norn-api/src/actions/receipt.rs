use norn_cell::{MAIN_WORLD, Receipt, compute::lineage::keyed_receipt_handle, engine::SqlEngine};
use norn_kernel::{ACTION_CALL_TYPE, ActionCallRecord, ActionOutcome};

use super::{ActionCallOutcome, ActionCommit, ActionReceipt, ActionRequest, TraceContext};
use crate::refusal::Refusal;

pub(super) fn caller_receipt<E: SqlEngine>(
    store: &norn_cell::HostStore<E>,
    action_id: &str,
    request: &ActionRequest,
    outcome: ActionOutcome,
    raw_hash: bool,
    key: &[u8],
) -> Result<ActionReceipt, Refusal> {
    let (outcome, record, receipt, version) = match outcome {
        ActionOutcome::Committed {
            receipt,
            record,
            target_version,
        } => {
            let receipt = store
                .read()
                .receipt_at(receipt.seq.0)
                .map_err(Refusal::host)?
                .ok_or_else(|| Refusal::host("the committed receipt is missing"))?;
            (
                ActionCallOutcome::Committed,
                record,
                receipt,
                target_version.0,
            )
        }
        ActionOutcome::Replayed { record } => {
            let receipt = original_receipt(store, action_id, &request.idempotency_key)?;
            let version = crate::action_admission::target_version(store, &receipt, &record)?;
            (ActionCallOutcome::Replayed, record, receipt, version)
        }
    };
    let receipt_hash = if raw_hash {
        receipt.hash.clone()
    } else {
        keyed_receipt_handle(key, &receipt.hash)
    };
    Ok(ActionReceipt {
        outcome,
        object_type: record.object.object_type.as_str().to_owned(),
        object_id: record.object.key,
        version,
        receipt: ActionCommit {
            receipt_hash,
            commit_seq: receipt.body.commit_seq,
            recorded_at_ms: receipt.body.logical_time,
        },
        trace: record.trace.map(TraceContext::from),
    })
}

pub(crate) fn record_commit_seq<E: SqlEngine>(
    store: &norn_cell::HostStore<E>,
    action_id: &str,
    idempotency_key: &str,
) -> Result<u64, Refusal> {
    Ok(original_receipt(store, action_id, idempotency_key)?
        .body
        .commit_seq)
}

pub(crate) fn recorded_target<E: SqlEngine>(
    store: &norn_cell::HostStore<E>,
    record: &ActionCallRecord,
    idempotency_key: &str,
) -> Result<(String, String, u64), Refusal> {
    let receipt = original_receipt(store, &record.action_id, idempotency_key)?;
    let version = crate::action_admission::target_version(store, &receipt, record)?;
    Ok((
        record.object.object_type.as_str().to_owned(),
        record.object.key.clone(),
        version,
    ))
}

pub(crate) fn original_receipt<E: SqlEngine>(
    store: &norn_cell::HostStore<E>,
    action_id: &str,
    idempotency_key: &str,
) -> Result<Receipt, Refusal> {
    let record_key = format!("{action_id}/{idempotency_key}");
    let read = store.read();
    let version = read
        .version(MAIN_WORLD, ACTION_CALL_TYPE, &record_key)
        .map_err(Refusal::host)?;
    read.receipt_for_fact_version(MAIN_WORLD, ACTION_CALL_TYPE, &record_key, version)
        .map_err(Refusal::host)
}
