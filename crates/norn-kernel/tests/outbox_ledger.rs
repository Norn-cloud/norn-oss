//! Pure reducer and replay tests for [`norn_kernel::world::outbox_ledger`].

use norn_ir::cell_id::CellId;
use norn_kernel::CommandId;
use norn_kernel::world::outbox::{OperationKey, OutboxState, Queue};
use norn_kernel::world::outbox_ledger::{
    ApplyStatus, CompensationStatus, DispatchProof, OperationLedger, OutboxDigest,
    OutboxLedgerRefusal as Refusal, OutboxRecord, OutboxRecordKind as Kind, OutcomeEvidence,
    OutcomeSource, ProviderDedupContract as Dedup, ReconciliationDecision as Decision,
    RecordedOutcome, ReissueAuthorization,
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
const FENCED: Applied = Err(Refusal::Fenced { fenced_at: 1 });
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

const fn reconcile(decision: Decision, commit_seq: u64) -> Kind {
    Kind::Reconciliation {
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
    for (r, expected) in cases {
        assert_eq!(&ledger.apply(r), expected, "{r:?}");
    }
}

#[test]
fn old_outcome_attaches_only_to_its_original_dispatch() {
    let op = op_key("pay/1");
    let first = |kind| rec(op, 1, kind);
    let history = [
        req(op, 1, 0xaa, Dedup::None, 10),
        first(Kind::Dispatched {
            claim_commit_seq: 11,
        }),
        first(Kind::CrashObserved),
        first(reconcile(
            Decision::AuthorizeReissue { next_generation: 2 },
            12,
        )),
        req(op, 2, 0xaa, Dedup::None, 13),
    ];
    let mut ledger = OperationLedger::replay(&history).unwrap();
    let h = ledger.head_projection();
    assert_eq!(
        (h.generation, h.state, h.outcome),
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
    let snap = ledger.clone();
    for (g, p) in [(2, proof), (1, forged)] {
        assert_eq!(
            ledger.apply(&rec(op, g, outcome(p, true, 0x11, 14))),
            Err(Refusal::InvalidDispatchProof)
        );
        assert_eq!(ledger, snap);
    }

    let late = first(outcome(proof, true, 0x11, 14));
    assert_eq!(ledger.apply(&late), APPLIED);
    let exp = RecordedOutcome {
        source: OutcomeSource::DispatchProof {
            claim_commit_seq: 11,
        },
        ok: true,
        outcome_digest: digest(0x11),
        commit_seq: 14,
    };
    assert_eq!(ledger.generation(1).unwrap().outcome(), Some(exp));
    assert_eq!(ledger.prior_confirmed_successes(), vec![1]);
    assert_eq!(ledger.head_projection().outcome, None);
    assert_eq!(ledger.apply(&late), Ok(ApplyStatus::IdempotentDuplicate));
    assert_eq!(
        ledger.apply(&first(outcome(proof, false, 0x22, 15))),
        Err(Refusal::OutcomeDiverged)
    );
    let mut full = history.to_vec();
    full.push(late);
    assert_eq!(OperationLedger::replay(&full).unwrap(), ledger);
}

#[test]
fn restore_fences_dispatch_outcomes_and_pre_restore_authorizations() {
    let op = op_key("restore");
    let first = |kind| rec(op, 1, kind);
    let consumed = |commit_seq| first(Kind::Consumed { commit_seq });
    let proof = DispatchProof {
        operation: op,
        generation: 1,
        claim_commit_seq: 2,
    };
    let confirmed = confirm(true, 0xfe);
    let reissue = Decision::AuthorizeReissue { next_generation: 3 };
    let fence = first(Kind::RestoreFenced { commit_seq: 4 });
    for (dedup, pre) in [
        (Dedup::OperationKeyIdempotent, outcome(proof, true, 0xfe, 3)),
        (Dedup::None, reconcile(confirmed, 3)),
        (Dedup::None, reconcile(reissue, 3)),
    ] {
        let mut ledger = OperationLedger::replay(&[
            req(op, 1, 0xaa, dedup, 1),
            first(Kind::Dispatched {
                claim_commit_seq: 2,
            }),
            first(pre),
            fence,
        ])
        .unwrap();
        assert_eq!(
            ledger.head_projection().state,
            OutboxState::ReconciliationRequired { fenced_at: 1 }
        );
        assert_eq!(ledger.head_projection().outcome, None);
        if matches!(pre, Kind::Outcome { .. }) {
            assert_applies(
                &mut ledger,
                &[
                    (
                        first(Kind::Dispatched {
                            claim_commit_seq: 5,
                        }),
                        FENCED,
                    ),
                    (consumed(5), FENCED),
                    (req(op, 2, 0xaa, dedup, 5), FENCED),
                    (
                        first(reconcile(confirm(false, 0), 6)),
                        Err(Refusal::OutcomeDiverged),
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
        } else if let Kind::Reconciliation { decision, .. } = pre {
            assert_eq!(ledger.apply(&first(reconcile(decision, 3))), FENCED);
            if decision == reissue {
                assert_eq!(ledger.authorized_reissue(), None);
                assert_eq!(ledger.apply(&req(op, 3, 0xaa, dedup, 5)), FENCED);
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
            panic!("unexpected evidence fixture: {pre:?}");
        }
        assert_eq!(ledger.apply(&consumed(7)), APPLIED);
        assert_eq!(
            ledger.head_projection().state,
            OutboxState::Consumed { commit_seq: 7 }
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct LedgerWorld(OperationLedger, bool);

#[cfg(not(target_arch = "wasm32"))]
impl std::hash::Hash for LedgerWorld {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        serde_json::to_string(&self.0)
            .unwrap_or_default()
            .hash(state);
        self.1.hash(state);
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct OperationLedgerModel {
    op: OperationKey,
    candidates: Vec<OutboxRecord>,
    inject_fence_bypass: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl stateright::Model for OperationLedgerModel {
    type State = LedgerWorld;
    type Action = OutboxRecord;
    fn init_states(&self) -> Vec<Self::State> {
        OperationLedger::start(&req(self.op, 0, 1, Dedup::None, 1))
            .into_iter()
            .map(|l| LedgerWorld(l, false))
            .collect()
    }
    fn actions(&self, _state: &Self::State, actions: &mut Vec<Self::Action>) {
        actions.extend(self.candidates.iter().copied());
    }
    fn next_state(&self, world: &Self::State, action: Self::Action) -> Option<Self::State> {
        let cur = &world.0;
        let behind = matches!(action.kind, Kind::Dispatched { .. })
            && cur.fence().is_some_and(|f| action.generation <= f);
        if self.inject_fence_bypass && behind {
            return Some(LedgerWorld(cur.clone(), true));
        }
        let mut next = cur.clone();
        if next.apply(&action) != APPLIED {
            assert_eq!(next, *cur);
            return None;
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
        if matches!(next.compensation(), Some(CompensationStatus::Pending { attempts, .. }) if attempts > 1)
        {
            return None;
        }
        Some(LedgerWorld(next, world.1 || behind))
    }
    fn properties(&self) -> Vec<stateright::Property<Self>> {
        use stateright::Property as P;
        vec![
            P::always("never-dispatch-behind-fence", |_, s: &Self::State| !s.1),
            P::sometimes("reaches-reissue", |_, s: &Self::State| {
                s.0.active_generation() > 0
            }),
            P::sometimes("reaches-prior-late-outcome", |_, s: &Self::State| {
                s.0.prior_generations()
                    .values()
                    .any(|g| g.outcome().is_some())
            }),
            P::sometimes("reaches-compensated", |_, s: &Self::State| {
                matches!(
                    s.0.compensation(),
                    Some(CompensationStatus::Compensated { .. })
                )
            }),
            P::sometimes("reaches-consumed", |_, s: &Self::State| {
                s.0.active().consumed_commit_seq().is_some()
            }),
        ]
    }
}

/// Exhaustive Stateright BFS over `OperationLedger` across generations 0..=2,
/// verifying step invariants, safety laws, named reachability scenarios, and
/// a negative fence-bypass check.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn stateright_operation_ledger_verifies_invariants_reachability_and_fence_bypass() {
    use stateright::{Checker, Model};
    let op = op_key("bfs/1");
    let mut candidates = Vec::new();
    for g in 0..=2_u64 {
        for p in [1, 2] {
            for d in [Dedup::None, Dedup::OperationKeyIdempotent] {
                candidates.push(req(op, g, p, d, 10));
            }
        }
        let seq = g.saturating_add(100);
        let proof = DispatchProof {
            operation: op,
            generation: g,
            claim_commit_seq: seq,
        };
        let mut kinds = vec![
            Kind::Dispatched {
                claim_commit_seq: seq,
            },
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
            kinds.push(reconcile(
                Decision::AuthorizeReissue {
                    next_generation: g.saturating_add(1),
                },
                35,
            ));
        }
        candidates.extend(kinds.into_iter().map(|kind| rec(op, g, kind)));
    }
    let run = |inject_fence_bypass| {
        OperationLedgerModel {
            op,
            candidates: candidates.clone(),
            inject_fence_bypass,
        }
        .checker()
        .threads(1)
        .target_state_count(600)
        .spawn_bfs()
        .join()
    };
    let checker = run(false);
    assert!(checker.unique_state_count() >= 50);
    checker.assert_properties();
    assert!(run(true).discovery("never-dispatch-behind-fence").is_some());
}
