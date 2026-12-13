use norn_ir::cell_id::CellId;
use norn_kernel::CommandId;
use norn_kernel::world::outbox::{OperationKey, Queue};
use norn_kernel::world::outbox_ledger::{
    ApplyStatus, DispatchProof, OperationLedger, OutboxDigest, OutboxLedgerRefusal as Refusal,
    OutboxRecord, OutboxRecordKind as Kind, OutcomeEvidence, ProviderDedupContract as Dedup,
    ReconciliationDecision as Decision, ReissueAuthorization,
};
#[allow(clippy::unwrap_used, reason = "constant valid test fixture key")]
fn op_key(name: &str) -> OperationKey {
    let cell = CellId::try_from("0123456789abcdef0123456789abcdef".to_owned()).unwrap();
    OperationKey::derive(&cell, &CommandId(name.to_owned())).unwrap()
}
const fn digest(byte: u8) -> OutboxDigest {
    OutboxDigest::from_bytes([byte; 32])
}
#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/outbox.rs"]
mod outbox_trace;
const APPLIED: Applied = Ok(ApplyStatus::Applied);
type Applied = Result<ApplyStatus, Refusal>;
const fn rec(operation: OperationKey, generation: u64, kind: Kind) -> OutboxRecord {
    OutboxRecord {
        operation,
        generation,
        kind,
    }
}
const fn req(op: OperationKey, g: u64, p: u8, dedup: Dedup, seq: u64) -> OutboxRecord {
    let kind = Kind::Requested {
        queue: Queue::Fifo,
        payload_digest: digest(p),
        dedup_contract: dedup,
        commit_seq: seq,
    };
    rec(op, g, kind)
}
const fn outcome(proof: DispatchProof, ok: bool, byte: u8, commit_seq: u64) -> Kind {
    Kind::Outcome {
        evidence: OutcomeEvidence::DispatchProof { proof },
        ok,
        outcome_digest: digest(byte),
        commit_seq,
    }
}
const fn dispatch(claim_commit_seq: u64) -> Kind {
    Kind::Dispatched { claim_commit_seq }
}
const fn proof(operation: OperationKey, generation: u64, claim_commit_seq: u64) -> DispatchProof {
    DispatchProof {
        operation,
        generation,
        claim_commit_seq,
    }
}
const fn reconcile(decision: Decision, commit_seq: u64) -> Kind {
    Kind::Reconciliation {
        decision,
        commit_seq,
    }
}
const fn reissue(next_generation: u64) -> Decision {
    Decision::AuthorizeReissue { next_generation }
}
const fn confirm(ok: bool, byte: u8) -> Decision {
    Decision::ConfirmedOutcome {
        ok,
        outcome_digest: digest(byte),
    }
}
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ledger_transitions_preserve_prior_generations_and_fences() {
    use norn_testkit::hegel::{Hegel, generators as gs};
    let op = op_key("transitions");
    let mut candidates = Vec::new();
    for g in 0..=2_u64 {
        for p in [1, 2] {
            for d in [Dedup::None, Dedup::OperationKeyIdempotent] {
                candidates.push(req(op, g, p, d, 10));
            }
        }
        let seq = g.saturating_add(100);
        let proof = proof(op, g, seq);
        let mut kinds = vec![
            dispatch(seq),
            Kind::CrashObserved,
            Kind::RestoreFenced { commit_seq: 25 },
            reconcile(Decision::RequireCompensation, 36),
            Kind::Consumed { commit_seq: 50 },
        ];
        for (ok, b) in [(false, 0xa1), (true, 0xa2)] {
            kinds.extend([
                outcome(proof, ok, b, 20),
                reconcile(confirm(ok, b), 30),
                Kind::Compensation { ok, commit_seq: 40 },
            ]);
        }
        if g < 2 {
            kinds.push(reconcile(reissue(g.saturating_add(1)), 35));
        }
        candidates.extend(kinds.into_iter().map(|kind| rec(op, g, kind)));
    }
    Hegel::new(|tc| {
        let initial = req(op, 0, 1, Dedup::None, 1);
        let mut ledger = OperationLedger::start(&initial).unwrap();
        let mut history = vec![initial];
        let indexes = tc.draw(
            gs::vecs(gs::integers::<usize>().max_value(candidates.len().saturating_sub(1)))
                .min_size(1)
                .max_size(32),
        );
        for index in indexes {
            let Some(&action) = candidates.get(index) else {
                unreachable!()
            };
            let cur = &ledger;
            let mut next = ledger.clone();
            if next.apply(&action) != APPLIED {
                assert_eq!(next, *cur);
                continue;
            }
            assert!(next.active_generation() >= cur.active_generation());
            for g in 0..=2 {
                if let Some(old) = cur.generation(g) {
                    let new = next.generation(g).unwrap_or_else(|| unreachable!());
                    assert_eq!(
                        (new.payload_digest, new.dedup_contract),
                        (old.payload_digest, old.dedup_contract)
                    );
                    assert!(old.dispatch().is_none_or(|p| new.dispatch() == Some(p)));
                    assert!(old.outcome().is_none_or(|o| new.outcome() == Some(o)));
                    assert!(
                        old.consumed_commit_seq()
                            .is_none_or(|s| new.consumed_commit_seq() == Some(s))
                    );
                }
            }
            if matches!(action.kind, Kind::Dispatched { .. }) {
                assert!(cur.fence().is_none_or(|f| action.generation > f));
                assert!(
                    cur.generation(action.generation)
                        .is_some_and(|e| e.dispatch().is_none())
                );
            }
            if matches!(action.kind, Kind::Requested { .. })
                && action.generation > cur.active_generation()
                && cur.active().is_ambiguous_dispatch()
                && cur.active().dedup_contract == Dedup::None
            {
                assert_eq!(
                    cur.authorized_reissue(),
                    Some(ReissueAuthorization {
                        from_generation: cur.active_generation(),
                        next_generation: action.generation,
                    })
                );
            }
            history.push(action);
            ledger = next;
        }
        assert_eq!(OperationLedger::replay(&history).unwrap(), ledger);
    })
    .run();
}
