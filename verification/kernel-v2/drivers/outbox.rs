use super::*;
use norn_kernel::world::outbox_ledger::{CompensationStatus, GenerationRecord};
use serde_json::{Value, json};
#[path = "stream.rs"]
mod stream;

fn entry(ledger: &OperationLedger, g: u64) -> Value {
    let r = ledger.generation(g);
    json!({
        "payload":r.map_or(0, |v| v.payload_digest.as_bytes()[0]),
        "dedup":r.is_some_and(|v| v.dedup_contract == Dedup::OperationKeyIdempotent),
        "proof":r.and_then(GenerationRecord::dispatch).map_or(0, |p| p.claim_commit_seq),
        "result":r.and_then(GenerationRecord::outcome).map_or(0_i32, |o| if o.ok {1} else {2}),
        "consumed":r.and_then(GenerationRecord::consumed_commit_seq).unwrap_or_default(),
        "crashed":r.is_some_and(GenerationRecord::is_outcome_unknown)
    })
}

fn command(op: OperationKey, a: &Value) -> stream::Result<OutboxRecord> {
    let g = a[1].as_u64().ok_or("generation")?;
    let result = u8::try_from(a[2].as_u64().ok_or("result")?)?;
    let claim = g.saturating_add(100);
    let kind = match a[0].as_str().ok_or("command")? {
        "Dispatch" => dispatch(claim),
        "Restore" => Kind::RestoreFenced { commit_seq: 10 },
        "Crash" => Kind::CrashObserved,
        "Authorize" => reconcile(reissue(g.saturating_add(1)), 11),
        "Confirm" => reconcile(confirm(result == 1, result), 12),
        "Outcome" => outcome(proof(op, g, claim), result == 1, result, 13),
        "Consume" => Kind::Consumed { commit_seq: 50 },
        "RequireCompensation" => reconcile(Decision::RequireCompensation, 14),
        "Compensate" => Kind::Compensation {
            ok: result == 1,
            commit_seq: 15,
        },
        _ => return Err("unknown command".into()),
    };
    Ok(rec(op, g, kind))
}

#[test]
fn trace_outbox() -> stream::Result {
    let op = op_key("trace");
    let mut ledger = OperationLedger::start(&req(op, 0, 1, Dedup::None, 1))?;
    stream::record(|action, a| {
        let applied = match action {
            "init" => true,
            "request" => {
                let dedup = if a[2] == true {
                    Dedup::OperationKeyIdempotent
                } else {
                    Dedup::None
                };
                ledger.apply(&req(
                    op,
                    a[0].as_u64().ok_or("generation")?,
                    u8::try_from(a[1].as_u64().ok_or("payload")?)?,
                    dedup,
                    2,
                )) == APPLIED
            }
            "apply" => ledger.apply(&command(op, a)?) == APPLIED,
            _ => return Err("unknown action".into()),
        };
        let compensation = match ledger.compensation() {
            None => "NoneDue",
            Some(CompensationStatus::Pending { attempts: 0, .. }) => "Pending",
            Some(CompensationStatus::Pending { .. }) => "Retrying",
            Some(CompensationStatus::Compensated { .. }) => "Compensated",
        };
        Ok(
            json!({"applied":applied,"data":{"a":entry(&ledger,0),"b":entry(&ledger,1),"c":entry(&ledger,2),
            "head":ledger.active_generation(),"fence":ledger.fence().map_or(-1,i128::from),
            "authorized":ledger.authorized_reissue().map_or(-1,|r| i128::from(r.next_generation)),
            "reconciled":ledger.active().has_reconciled_outcome(),"compensation":compensation}}),
        )
    })
}
