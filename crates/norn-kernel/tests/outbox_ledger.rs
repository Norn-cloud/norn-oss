//! Pure reducer and replay tests for [`norn_kernel::world::outbox_ledger`].

use std::collections::{BTreeSet, VecDeque};

use norn_ir::cell_id::CellId;
use norn_kernel::CommandId;
use norn_kernel::world::outbox::{OperationKey, OutboxState, Queue};
use norn_kernel::world::outbox_ledger::{
    ApplyStatus, CompensationStatus, DispatchProof, OperationLedger, OutboxDigest,
    OutboxLedgerRefusal, OutboxRecord, OutboxRecordKind, OutcomeEvidence, OutcomeSource,
    ProviderDedupContract as Dedup, ReconciliationDecision as Decision, RecordedOutcome,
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

const APPLIED: Applied = Ok(ApplyStatus::Applied);
const FENCED: Applied = Err(OutboxLedgerRefusal::Fenced { fenced_at: 1 });

type Applied = Result<ApplyStatus, OutboxLedgerRefusal>;

const fn request(
    op: OperationKey,
    generation: u64,
    payload: u8,
    dedup: Dedup,
    seq: u64,
) -> OutboxRecord {
    record(
        op,
        generation,
        OutboxRecordKind::Requested {
            queue: Queue::Fifo,
            payload_digest: digest(payload),
            dedup_contract: dedup,
            commit_seq: seq,
        },
    )
}

const fn record(operation: OperationKey, generation: u64, kind: OutboxRecordKind) -> OutboxRecord {
    OutboxRecord {
        operation,
        generation,
        kind,
    }
}

const fn dispatched(claim_commit_seq: u64) -> OutboxRecordKind {
    OutboxRecordKind::Dispatched { claim_commit_seq }
}

const fn outcome(proof: DispatchProof, ok: bool, byte: u8, commit_seq: u64) -> OutboxRecordKind {
    OutboxRecordKind::Outcome {
        evidence: OutcomeEvidence::DispatchProof { proof },
        ok,
        outcome_digest: digest(byte),
        commit_seq,
    }
}

const fn reconcile(decision: Decision, commit_seq: u64) -> OutboxRecordKind {
    OutboxRecordKind::Reconciliation {
        decision,
        commit_seq,
    }
}

const fn confirm(ok: bool, byte: u8) -> Decision {
    Decision::ConfirmedOutcome {
        ok,
        outcome_digest: digest(byte),
    }
}

#[track_caller]
fn assert_applies(ledger: &mut OperationLedger, cases: &[(OutboxRecord, Applied)]) {
    for (record, expected) in cases {
        assert_eq!(&ledger.apply(record), expected, "{record:?}");
    }
}

#[test]
fn old_outcome_attaches_only_to_its_original_dispatch() {
    let op = op_key("pay/1");
    let first = |kind| record(op, 1, kind);
    let request = |generation, seq| request(op, generation, 0xaa, Dedup::None, seq);
    let history = [
        request(1, 10),
        first(dispatched(11)),
        first(OutboxRecordKind::CrashObserved),
        first(reconcile(
            Decision::AuthorizeReissue { next_generation: 2 },
            12,
        )),
        request(2, 13),
    ];
    let mut ledger = OperationLedger::replay(&history).unwrap();
    let head = ledger.head_projection();
    assert_eq!(
        (head.generation, head.state, head.outcome),
        (2, OutboxState::Requested, None)
    );
    assert_eq!(ledger.prior_confirmed_successes(), Vec::<u64>::new());

    let proof = DispatchProof {
        operation: op,
        generation: 1,
        claim_commit_seq: 11,
    };
    let forged = DispatchProof {
        claim_commit_seq: 999,
        ..proof
    };
    let snapshot = ledger.clone();
    for (generation, proof) in [(2, proof), (1, forged)] {
        assert_eq!(
            ledger.apply(&record(op, generation, outcome(proof, true, 0x11, 14))),
            Err(OutboxLedgerRefusal::InvalidDispatchProof)
        );
        assert_eq!(ledger, snapshot);
    }

    let late = first(outcome(proof, true, 0x11, 14));
    assert_eq!(ledger.apply(&late), APPLIED);
    assert_eq!(
        ledger.generation(1).unwrap().outcome(),
        Some(RecordedOutcome {
            source: OutcomeSource::DispatchProof {
                claim_commit_seq: 11
            },
            ok: true,
            outcome_digest: digest(0x11),
            commit_seq: 14
        })
    );
    assert_eq!(ledger.head_projection(), head);
    assert_eq!(ledger.prior_confirmed_successes(), vec![1]);
    assert_eq!(
        ledger.apply(&first(OutboxRecordKind::Consumed { commit_seq: 15 })),
        Err(OutboxLedgerRefusal::StaleGeneration)
    );
    let mut full = history.to_vec();
    full.push(late);
    assert_eq!(OperationLedger::replay(&full).unwrap(), ledger);
}

#[test]
fn restore_fences_dispatch_outcomes_and_pre_restore_authorizations() {
    let op = op_key("restore");
    let first = |kind| record(op, 1, kind);
    let consumed = |commit_seq| first(OutboxRecordKind::Consumed { commit_seq });
    let proof = DispatchProof {
        operation: op,
        generation: 1,
        claim_commit_seq: 2,
    };
    let confirmed = confirm(true, 0xfe);
    let reissue = Decision::AuthorizeReissue { next_generation: 3 };
    let fence = first(OutboxRecordKind::RestoreFenced { commit_seq: 4 });
    for (dedup, pre_restore) in [
        (Dedup::OperationKeyIdempotent, outcome(proof, true, 0xfe, 3)),
        (Dedup::None, reconcile(confirmed, 3)),
        (Dedup::None, reconcile(reissue, 3)),
    ] {
        let mut ledger = OperationLedger::replay(&[
            request(op, 1, 0xaa, dedup, 1),
            first(dispatched(2)),
            first(pre_restore),
            fence,
        ])
        .unwrap();
        assert_eq!(
            ledger.head_projection().state,
            OutboxState::ReconciliationRequired { fenced_at: 1 }
        );
        assert_eq!(ledger.head_projection().outcome, None);
        if matches!(pre_restore, OutboxRecordKind::Outcome { .. }) {
            assert_applies(
                &mut ledger,
                &[
                    (first(dispatched(5)), FENCED),
                    (consumed(5), FENCED),
                    (request(op, 2, 0xaa, dedup, 5), FENCED),
                    (
                        first(reconcile(confirm(false, 0), 6)),
                        Err(OutboxLedgerRefusal::OutcomeDiverged),
                    ),
                    (first(reconcile(confirmed, 6)), APPLIED),
                ],
            );
            assert_eq!(
                ledger.active().outcome().unwrap().source,
                OutcomeSource::DispatchProof {
                    claim_commit_seq: 2
                }
            );
            assert_eq!(ledger.head_projection().state, OutboxState::Succeeded);
        } else if let OutboxRecordKind::Reconciliation { decision, .. } = pre_restore {
            assert_eq!(ledger.apply(&first(reconcile(decision, 3))), FENCED);
            if decision == reissue {
                assert_eq!(ledger.authorized_reissue(), None);
                assert_eq!(ledger.apply(&request(op, 3, 0xaa, dedup, 5)), FENCED);
                continue;
            }
            assert_applies(
                &mut ledger,
                &[
                    (consumed(5), FENCED),
                    (first(reconcile(confirmed, 6)), APPLIED),
                ],
            );
        } else {
            panic!("unexpected evidence fixture: {pre_restore:?}");
        }
        assert_eq!(ledger.apply(&consumed(7)), APPLIED);
        assert_eq!(
            ledger.head_projection().state,
            OutboxState::Consumed { commit_seq: 7 }
        );
    }
}

fn bfs_candidates(op: OperationKey) -> Vec<OutboxRecord> {
    let mut records = Vec::new();
    for generation in 0..=2_u64 {
        for payload in [1, 2] {
            for dedup in [Dedup::None, Dedup::OperationKeyIdempotent] {
                records.push(request(op, generation, payload, dedup, 10));
            }
        }
        let claim_commit_seq = generation.saturating_add(100);
        let proof = DispatchProof {
            operation: op,
            generation,
            claim_commit_seq,
        };
        let mut kinds = vec![dispatched(claim_commit_seq)];
        for (ok, byte) in [(false, 0xa1), (true, 0xa2)] {
            kinds.extend([
                outcome(proof, ok, byte, 20),
                reconcile(confirm(ok, byte), 30),
                OutboxRecordKind::Compensation { ok, commit_seq: 40 },
            ]);
        }
        kinds.extend([
            OutboxRecordKind::CrashObserved,
            OutboxRecordKind::RestoreFenced { commit_seq: 25 },
        ]);
        if generation < 2 {
            kinds.push(reconcile(
                Decision::AuthorizeReissue {
                    next_generation: generation.saturating_add(1),
                },
                35,
            ));
        }
        kinds.extend([
            reconcile(Decision::RequireCompensation, 36),
            OutboxRecordKind::Consumed { commit_seq: 50 },
        ]);
        records.extend(kinds.into_iter().map(|kind| record(op, generation, kind)));
    }
    records
}

#[expect(
    clippy::panic,
    reason = "an absent generation violates the tested invariant"
)]
fn assert_step_invariants(
    current: &OperationLedger,
    next: &OperationLedger,
    operation: &OutboxRecord,
) {
    assert!(next.active_generation() >= current.active_generation());
    for generation in 0..=2 {
        let Some(old) = current.generation(generation) else {
            continue;
        };
        let Some(new) = next.generation(generation) else {
            panic!("generation {generation} disappeared")
        };
        assert_eq!(
            (new.payload_digest, new.dedup_contract),
            (old.payload_digest, old.dedup_contract)
        );
        assert!(
            old.dispatch()
                .is_none_or(|proof| new.dispatch() == Some(proof))
        );
        assert!(
            old.outcome()
                .is_none_or(|outcome| new.outcome() == Some(outcome))
        );
        assert!(
            old.consumed_commit_seq()
                .is_none_or(|seq| new.consumed_commit_seq() == Some(seq))
        );
    }
    if matches!(operation.kind, OutboxRecordKind::Dispatched { .. }) {
        assert!(
            current
                .fence()
                .is_none_or(|fence| operation.generation > fence)
        );
        assert!(
            current
                .generation(operation.generation)
                .is_some_and(|entry| entry.dispatch().is_none())
        );
    }
    if matches!(operation.kind, OutboxRecordKind::Requested { .. })
        && operation.generation > current.active_generation()
        && current.active().is_ambiguous_dispatch()
        && current.active().dedup_contract == Dedup::None
    {
        assert_eq!(
            current.authorized_reissue(),
            Some(ReissueAuthorization {
                from_generation: current.active_generation(),
                next_generation: operation.generation,
            })
        );
    }
}

/// Bounded BFS over reachable `OperationLedger` states across generations
/// 0..=2 verifying monotonicity, write-once immutability, fence enforcement,
/// and ambiguous-dispatch reconciliation gating.
#[test]
fn bounded_bfs_preserves_all_immutable_generation_invariants() {
    let op = op_key("bfs/1");
    let start = OperationLedger::start(&request(op, 0, 1, Dedup::None, 1)).unwrap();
    let candidates = bfs_candidates(op);
    let key_of = |ledger: &OperationLedger| serde_json::to_string(ledger).unwrap();
    let mut seen: BTreeSet<String> = BTreeSet::from([key_of(&start)]);
    let mut queue: VecDeque<OperationLedger> = VecDeque::from([start]);
    let mut explored = 0_usize;

    while let Some(current) = queue.pop_front() {
        explored = explored.saturating_add(1);
        for record in &candidates {
            let mut next = current.clone();
            match next.apply(record) {
                Err(_) | Ok(ApplyStatus::IdempotentDuplicate) => assert_eq!(next, current),
                Ok(ApplyStatus::Applied) => {
                    assert_step_invariants(&current, &next, record);
                    let under_cap = !matches!(
                        next.compensation(),
                        Some(CompensationStatus::Pending { attempts, .. }) if attempts > 2
                    );
                    if under_cap && seen.len() < 400 && seen.insert(key_of(&next)) {
                        queue.push_back(next);
                    }
                }
            }
        }
    }
    assert!(
        explored >= 50,
        "expected >= 50 explored states, got {explored}"
    );
}
