use norn_ir::cell_id::CellId;
use norn_kernel::CommandId;
use norn_kernel::world::outbox::{OperationKey, Queue};
use norn_kernel::world::outbox_ledger::{
    ApplyStatus, ClaimClosure, DispatchProof, GenerationLifecycle as Stage, OperationLedger,
    OutboxDigest, OutboxLedgerRefusal as Refusal, OutboxRecord, OutboxRecordKind as Kind,
    OutcomeEvidence, ProviderDedupContract as Dedup, ReconciliationDecision as Decision,
    ReissueAuthorization,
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
#[path = "../../../verification/kernel-v2/drivers/external_work.rs"]
mod external_work_trace;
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
#[cfg(kernel_trace)]
const fn req(op: OperationKey, g: u64, p: u8, dedup: Dedup, seq: u64) -> OutboxRecord {
    req_on(Queue::Fifo, op, g, p, dedup, seq)
}
const fn req_on(
    queue: Queue,
    op: OperationKey,
    g: u64,
    p: u8,
    dedup: Dedup,
    seq: u64,
) -> OutboxRecord {
    let kind = Kind::Requested {
        queue,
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
const CLOSE: Kind = Kind::ClaimClosed {
    reason: ClaimClosure::Expired,
    commit_seq: 22,
};
fn external_step_is_allowed(cur: &OperationLedger, action: &OutboxRecord) {
    let active = cur.active();
    let fenced = cur.fence().is_some_and(|f| active.generation <= f);
    let ended = fenced || active.is_outcome_unknown();
    let on_active = action.generation == active.generation;
    match action.kind {
        Kind::Requested { payload_digest, .. } => {
            assert_eq!(
                cur.authorized_reissue(),
                Some(ReissueAuthorization {
                    from_generation: active.generation,
                    next_generation: action.generation,
                })
            );
            assert_eq!(payload_digest, active.payload_digest);
            assert!(ended && active.outcome().is_none());
        }
        Kind::Dispatched { .. } => {
            assert!(!fenced && active.lifecycle == Stage::Requested);
            assert_eq!(cur.prior_confirmed_successes(), Vec::<u64>::new());
        }
        Kind::Outcome { evidence, .. } => {
            let OutcomeEvidence::DispatchProof { proof } = evidence else {
                unreachable!()
            };
            assert_eq!(active.dispatch(), Some(proof));
            assert!(on_active && !fenced && matches!(active.lifecycle, Stage::Dispatched { .. }));
        }
        Kind::ClaimClosed { .. } => {
            assert!(on_active && !fenced && matches!(active.lifecycle, Stage::Dispatched { .. }));
        }
        Kind::CrashObserved => unreachable!(),
        Kind::Reconciliation {
            decision: Decision::NotDispatched,
            ..
        } => {
            assert!(on_active && !fenced && active.lifecycle == Stage::Requested);
            assert!(
                cur.prior_generations()
                    .values()
                    .all(|prior| prior.dispatch().is_none() || prior.outcome().is_some())
            );
        }
        Kind::Reconciliation {
            decision,
            commit_seq,
        } => {
            assert!(!on_active || ended);
            assert!(
                !on_active
                    || active
                        .fenced_commit_seq()
                        .is_none_or(|fenced_at| commit_seq > fenced_at)
            );
            if let Decision::AuthorizeReissue { next_generation } = decision {
                assert_eq!(active.generation.checked_add(1), Some(next_generation));
            }
        }
        Kind::Compensation { .. } => {
            assert!(on_active && (fenced || cur.compensation().is_some()));
        }
        Kind::Consumed { .. } => {
            assert!(on_active && active.outcome().is_some());
            assert!(!fenced || active.has_reconciled_outcome());
        }
        Kind::RestoreFenced { .. } => assert!(on_active),
    }
}
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ledger_transitions_preserve_prior_generations_and_fences() {
    let op = op_key("transitions");
    let queues = [Queue::Fifo, Queue::External].map(|queue| (queue, candidates(queue, op)));
    norn_testkit::assert_hegel(3000, |tc| {
        let external = tc.draw(norn_testkit::hegel::generators::booleans());
        let [fifo, outside] = &queues;
        let (queue, candidates) = if external { outside } else { fifo };
        check_transitions(*queue, op, candidates, &tc);
    });
}
#[cfg(not(target_arch = "wasm32"))]
fn candidates(queue: Queue, op: OperationKey) -> Vec<OutboxRecord> {
    let mut candidates = Vec::new();
    for g in 0..=2_u64 {
        for p in [1, 2] {
            for d in [Dedup::None, Dedup::OperationKeyIdempotent] {
                candidates.push(req_on(queue, op, g, p, d, 10));
            }
        }
        let seq = g.saturating_add(100);
        let proof = proof(op, g, seq);
        let mut kinds = vec![
            dispatch(seq),
            Kind::CrashObserved,
            CLOSE,
            reconcile(Decision::NotDispatched, 37),
            Kind::RestoreFenced { commit_seq: 25 },
            reconcile(Decision::RequireCompensation, 36),
            reconcile(Decision::RequireCompensation, 24),
            reconcile(reissue(2), 24),
            Kind::Consumed { commit_seq: 50 },
        ];
        for (ok, b) in [(false, 0xa1), (true, 0xa2)] {
            kinds.extend([
                outcome(proof, ok, b, 20),
                outcome(
                    DispatchProof {
                        claim_commit_seq: seq.saturating_add(1),
                        ..proof
                    },
                    ok,
                    b,
                    20,
                ),
                reconcile(confirm(ok, b), 24),
                reconcile(confirm(ok, b), 30),
                Kind::Compensation { ok, commit_seq: 40 },
            ]);
        }
        if g < 2 {
            kinds.push(reconcile(reissue(g.saturating_add(1)), 35));
            kinds.push(reconcile(reissue(2), 35));
        }
        candidates.extend(kinds.into_iter().map(|kind| rec(op, g, kind)));
    }
    candidates
}
#[cfg(not(target_arch = "wasm32"))]
fn step_is_sound(
    queue: Queue,
    cur: &OperationLedger,
    action: &OutboxRecord,
    next: &OperationLedger,
) {
    assert!(next.active_generation() >= cur.active_generation());
    assert!(!cur.is_terminal() || action.generation < cur.active_generation());
    if queue == Queue::External {
        external_step_is_allowed(cur, action);
    }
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
    if matches!(action.kind, Kind::RestoreFenced { .. }) {
        assert_eq!(next.authorized_reissue(), None);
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
}
#[cfg(not(target_arch = "wasm32"))]
fn check_transitions(
    queue: Queue,
    op: OperationKey,
    candidates: &[OutboxRecord],
    tc: &norn_testkit::hegel::TestCase,
) {
    use norn_testkit::hegel::generators as gs;
    let initial = req_on(queue, op, 0, 1, Dedup::None, 1);
    let Ok(mut ledger) = OperationLedger::start(&initial) else {
        unreachable!()
    };
    let mut history = vec![initial];
    for choice in tc.draw(gs::vecs(gs::integers::<usize>()).min_size(8).max_size(16)) {
        let mut steps = Vec::new();
        for action in candidates {
            let mut next = ledger.clone();
            if next.apply(action) == APPLIED {
                step_is_sound(queue, &ledger, action, &next);
                steps.push((*action, next));
            } else {
                assert_eq!(next, ledger);
            }
        }
        if choice.checked_rem(8) != Some(0) && steps.iter().any(|(_, next)| !next.is_terminal()) {
            steps.retain(|(_, next)| !next.is_terminal());
        }
        let Some((action, next)) = choice
            .checked_div(8)
            .unwrap_or_default()
            .checked_rem(steps.len())
            .map(|index| steps.swap_remove(index))
        else {
            break;
        };
        history.push(action);
        ledger = next;
    }
    assert_eq!(OperationLedger::replay(&history).as_ref(), Ok(&ledger));
}
