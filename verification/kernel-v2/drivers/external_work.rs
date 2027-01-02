use super::*;
use norn_kernel::world::outbox_ledger::{CompensationStatus, GenerationRecord, OutcomeSource};
use serde_json::{Value, json};
use std::io::{self, Write as _};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const FENCED_AT: u64 = 10;

fn entry(ledger: &OperationLedger, g: u64) -> Value {
    let Some(r) = ledger.generation(g) else {
        return json!({"stage":"Empty","payload":0,"dedup":false,"claim":0,"result":0,
            "source":"Nobody","fenced":false,"reconciled":false});
    };
    json!({
        "stage": match r.lifecycle {
            Stage::Requested => "Waiting",
            Stage::Dispatched { .. } => "Claimed",
            Stage::OutcomeUnknown { .. } => "Unknown",
            Stage::Resolved { .. } => "Resolved",
            Stage::Consumed { .. } => "Consumed",
            Stage::Withdrawn { .. } => "Withdrawn",
        },
        "payload": r.payload_digest.as_bytes()[0],
        "dedup": r.dedup_contract == Dedup::OperationKeyIdempotent,
        "claim": r.dispatch().map_or(0, |p| p.claim_commit_seq),
        "result": r.outcome().map_or(0, |o| {
            let told = o.outcome_digest.as_bytes()[0];
            if o.ok == (told == 1) { told } else { u8::MAX }
        }),
        "source": match r.outcome().map(|o| o.source) {
            None => "Nobody",
            Some(OutcomeSource::DispatchProof { .. }) => "Service",
            Some(OutcomeSource::Reconciliation) => "Person",
            Some(OutcomeSource::Resolved) => "Assumed",
        },
        "fenced": r.fenced_commit_seq().is_some(),
        "reconciled": GenerationRecord::has_reconciled_outcome(r),
    })
}

fn number(a: &Value, i: usize) -> Outcome<u64> {
    Ok(a[i].as_u64().ok_or("number")?)
}

fn small(a: &Value, i: usize) -> Outcome<u8> {
    Ok(u8::try_from(number(a, i)?)?)
}

fn decided_at(a: &Value, i: usize) -> u64 {
    if a[i] == true {
        FENCED_AT
    } else {
        FENCED_AT.saturating_add(1)
    }
}

fn command(op: OperationKey, action: &str, a: &Value) -> Outcome<OutboxRecord> {
    let g = number(a, usize::from(matches!(action, "end" | "close_out")))?;
    let kind = match action {
        "request" => {
            let dedup = if a[2] == true {
                Dedup::OperationKeyIdempotent
            } else {
                Dedup::None
            };
            return Ok(req_on(Queue::External, op, g, small(a, 1)?, dedup, 2));
        }
        "claim" => dispatch(number(a, 1)?),
        "report" => {
            let result = small(a, 2)?;
            outcome(proof(op, g, number(a, 1)?), result == 1, result, 13)
        }
        "end" => match a[0].as_str() {
            Some("Close") => CLOSE,
            Some("Crash") => Kind::CrashObserved,
            Some("Assume") => Kind::Outcome {
                evidence: OutcomeEvidence::Resolved,
                ok: true,
                outcome_digest: digest(1),
                commit_seq: 13,
            },
            _ => return Err("unknown work".into()),
        },
        "confirm" => {
            let result = small(a, 1)?;
            reconcile(confirm(result == 1, result), decided_at(a, 2))
        }
        "restore" => Kind::RestoreFenced {
            commit_seq: FENCED_AT,
        },
        "close_out" => match a[0].as_str() {
            Some("NotSent") => reconcile(Decision::NotDispatched, 16),
            Some("Consume") => Kind::Consumed { commit_seq: 50 },
            _ => return Err("unknown end".into()),
        },
        "authorize" => reconcile(reissue(number(a, 1)?), decided_at(a, 2)),
        "demand" => reconcile(Decision::RequireCompensation, decided_at(a, 1)),
        "compensate" => Kind::Compensation {
            ok: a[1] == true,
            commit_seq: 15,
        },
        _ => return Err("unknown action".into()),
    };
    Ok(rec(op, g, kind))
}

fn observed(ledger: &OperationLedger, answer: &str) -> Value {
    let compensation = match ledger.compensation() {
        None => "NoneDue",
        Some(CompensationStatus::Pending { attempts: 0, .. }) => "Pending",
        Some(CompensationStatus::Pending { .. }) => "Retrying",
        Some(CompensationStatus::Compensated { .. }) => "Compensated",
    };
    json!({"answer":answer,"data":{
        "a":entry(ledger,0),"b":entry(ledger,1),"c":entry(ledger,2),
        "head":ledger.active_generation(),"compensation":compensation,
        "authorized":ledger.authorized_reissue().map_or(-1,|r| i128::from(r.next_generation)),
    }})
}

#[test]
fn trace_external_work() -> Outcome<()> {
    let op = op_key("trace");
    let first = req_on(Queue::External, op, 0, 1, Dedup::OperationKeyIdempotent, 1);
    let mut ledger = OperationLedger::start(&first)?;
    norn_testkit::finite::check_oracle(io::stdin().lines(), |line| -> Outcome<()> {
        let step: Value = serde_json::from_str(&line?)?;
        let action = step["action"].as_str().ok_or("missing action")?;
        let (action, tried) = action
            .strip_prefix("try:")
            .map_or((action, false), |action| (action, true));
        let before = if action == "init" {
            OperationLedger::start(&first)?
        } else {
            ledger.clone()
        };
        let mut next = before.clone();
        let mut answer = "Applied";
        if action != "init" {
            let record = command(op, action, &step["args"])?;
            answer = match next.apply(&record) {
                Ok(ApplyStatus::Applied) => {
                    step_is_sound(Queue::External, &before, &record, &next);
                    "Applied"
                }
                Ok(ApplyStatus::IdempotentDuplicate) => "Repeated",
                Err(_refusal) => "Refused",
            };
            assert!(answer == "Applied" || next == before);
        }
        writeln!(io::stdout(), "\n{}", observed(&next, answer))?;
        ledger = if tried { before } else { next };
        Ok(())
    })
}
