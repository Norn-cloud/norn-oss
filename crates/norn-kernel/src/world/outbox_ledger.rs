#![deny(clippy::wildcard_enum_match_arm)]

mod types;

use std::collections::BTreeMap;

use serde::Serialize;

use super::outbox::{OperationKey, OutboxState, Queue};
pub use types::{
    ApplyStatus, ClaimClosure, CompensationStatus, DispatchProof, GenerationFenceState,
    GenerationKey, GenerationLifecycle, GenerationRecord, HeadProjection, OutboxDigest,
    OutboxLedgerRefusal, OutboxRecord, OutboxRecordKind, OutcomeEvidence, OutcomeSource,
    ProviderDedupContract, ReconciliationDecision, ReconciliationEntry, RecordedOutcome,
    ReissueAuthorization,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationLedger {
    operation: OperationKey,
    queue: Queue,
    active: GenerationRecord,
    prior_generations: BTreeMap<u64, GenerationRecord>,
    fence: Option<u64>,
    authorized_reissue: Option<ReissueAuthorization>,
    compensation: Option<CompensationStatus>,
}

impl OperationLedger {
    pub const fn start(record: &OutboxRecord) -> Result<Self, OutboxLedgerRefusal> {
        let OutboxRecordKind::Requested {
            queue,
            payload_digest,
            dedup_contract,
            commit_seq,
        } = record.kind
        else {
            return Err(OutboxLedgerRefusal::NotInitialized);
        };
        Ok(Self {
            operation: record.operation,
            queue,
            active: GenerationRecord {
                generation: record.generation,
                queue,
                payload_digest,
                dedup_contract,
                enqueue_commit_seq: commit_seq,
                lifecycle: GenerationLifecycle::Requested,
                restore_fence: GenerationFenceState::Unfenced,
                reconciliations: Vec::new(),
            },
            prior_generations: BTreeMap::new(),
            fence: None,
            authorized_reissue: None,
            compensation: None,
        })
    }

    pub fn replay(records: &[OutboxRecord]) -> Result<Self, OutboxLedgerRefusal> {
        let Some((first, rest)) = records.split_first() else {
            return Err(OutboxLedgerRefusal::EmptyLog);
        };
        let mut ledger = Self::start(first)?;
        for record in rest {
            let _status = ledger.apply(record)?;
        }
        Ok(ledger)
    }

    #[must_use]
    pub const fn operation(&self) -> OperationKey {
        self.operation
    }

    #[must_use]
    pub const fn queue(&self) -> Queue {
        self.queue
    }

    #[must_use]
    pub const fn active_generation(&self) -> u64 {
        self.active.generation
    }

    #[must_use]
    pub const fn active(&self) -> &GenerationRecord {
        &self.active
    }

    #[must_use]
    pub const fn prior_generations(&self) -> &BTreeMap<u64, GenerationRecord> {
        &self.prior_generations
    }

    #[must_use]
    pub const fn fence(&self) -> Option<u64> {
        self.fence
    }

    #[must_use]
    pub const fn authorized_reissue(&self) -> Option<ReissueAuthorization> {
        self.authorized_reissue
    }

    #[must_use]
    pub const fn compensation(&self) -> Option<CompensationStatus> {
        self.compensation
    }

    #[must_use]
    pub fn generation(&self, generation: u64) -> Option<&GenerationRecord> {
        if generation == self.active.generation {
            Some(&self.active)
        } else {
            self.prior_generations.get(&generation)
        }
    }

    #[must_use]
    pub fn prior_confirmed_successes(&self) -> Vec<u64> {
        self.prior_generations
            .iter()
            .filter(|(_, rec)| rec.outcome().is_some_and(|outcome| outcome.ok))
            .map(|(gen_id, _)| *gen_id)
            .collect()
    }

    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self.compensation,
            Some(CompensationStatus::Compensated { .. })
        ) || matches!(
            self.active.lifecycle,
            GenerationLifecycle::Consumed { .. } | GenerationLifecycle::Withdrawn { .. }
        )
    }

    #[must_use]
    pub fn head_projection(&self) -> HeadProjection {
        let active_fence = self.active_fence();
        let reconciled_outcome = self.active.has_reconciled_outcome();
        let masked_by_fence = active_fence.is_some() && !reconciled_outcome;

        let state = match self.compensation {
            Some(CompensationStatus::Compensated { .. }) => OutboxState::Compensated,
            Some(CompensationStatus::Pending { attempts, .. }) => {
                OutboxState::CompensationPending { attempts }
            }
            None => match self.active.lifecycle {
                GenerationLifecycle::Consumed {
                    consumed_commit_seq,
                    ..
                } => OutboxState::Consumed {
                    commit_seq: consumed_commit_seq,
                },
                GenerationLifecycle::Withdrawn { commit_seq } => {
                    OutboxState::Withdrawn { commit_seq }
                }
                GenerationLifecycle::Requested
                | GenerationLifecycle::Dispatched { .. }
                | GenerationLifecycle::OutcomeUnknown { .. }
                | GenerationLifecycle::Resolved { .. } => {
                    if let Some(fenced_at) = active_fence.filter(|_| !reconciled_outcome) {
                        OutboxState::ReconciliationRequired { fenced_at }
                    } else {
                        match self.active.lifecycle {
                            GenerationLifecycle::Requested => OutboxState::Requested,
                            GenerationLifecycle::Dispatched { .. } => OutboxState::Dispatched {
                                generation: self.active.generation,
                            },
                            GenerationLifecycle::OutcomeUnknown { .. } => {
                                OutboxState::OutcomeUnknown {
                                    generation: self.active.generation,
                                }
                            }
                            GenerationLifecycle::Resolved { outcome, .. } => {
                                if outcome.ok {
                                    OutboxState::Succeeded
                                } else {
                                    OutboxState::Failed
                                }
                            }
                            GenerationLifecycle::Consumed {
                                consumed_commit_seq,
                                ..
                            } => OutboxState::Consumed {
                                commit_seq: consumed_commit_seq,
                            },
                            GenerationLifecycle::Withdrawn { commit_seq } => {
                                OutboxState::Withdrawn { commit_seq }
                            }
                        }
                    }
                }
            },
        };

        let outcome = if masked_by_fence {
            None
        } else {
            self.active.outcome()
        };

        HeadProjection {
            operation: self.operation,
            queue: self.queue,
            generation: self.active.generation,
            payload_digest: self.active.payload_digest,
            dedup_contract: self.active.dedup_contract,
            state,
            outcome,
        }
    }

    pub fn apply(&mut self, record: &OutboxRecord) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if record.operation != self.operation {
            return Err(OutboxLedgerRefusal::OperationMismatch);
        }
        if let OutboxRecordKind::Requested {
            queue,
            payload_digest,
            dedup_contract,
            ..
        } = record.kind
            && let Some(existing) = self.generation(record.generation)
        {
            if queue != self.queue {
                return Err(OutboxLedgerRefusal::QueueChanged);
            }
            if existing.payload_digest != payload_digest
                || existing.dedup_contract != dedup_contract
            {
                return Err(OutboxLedgerRefusal::PayloadDiverged);
            }
            return Ok(ApplyStatus::IdempotentDuplicate);
        }
        if record.generation < self.active.generation {
            return self.apply_prior(record);
        }
        if self.is_terminal() {
            return Err(OutboxLedgerRefusal::Terminal);
        }

        match record.kind {
            OutboxRecordKind::Requested {
                queue,
                payload_digest,
                dedup_contract,
                commit_seq,
            } => self.apply_requested(
                record.generation,
                queue,
                payload_digest,
                dedup_contract,
                commit_seq,
            ),
            OutboxRecordKind::Dispatched { claim_commit_seq } => {
                self.apply_dispatched(record.generation, claim_commit_seq)
            }
            OutboxRecordKind::Outcome {
                evidence,
                ok,
                outcome_digest,
                commit_seq,
            } => self.apply_active_outcome(
                record.generation,
                evidence,
                ok,
                outcome_digest,
                commit_seq,
            ),
            OutboxRecordKind::CrashObserved => self.apply_active_crash(record.generation),
            OutboxRecordKind::ClaimClosed { .. } => self.apply_claim_closed(record.generation),
            OutboxRecordKind::RestoreFenced { commit_seq } => {
                self.apply_restore_fenced(record.generation, commit_seq)
            }
            OutboxRecordKind::Reconciliation {
                decision,
                commit_seq,
            } => self.apply_reconciliation(record.generation, decision, commit_seq),
            OutboxRecordKind::Compensation { ok, commit_seq } => {
                self.apply_compensation(record.generation, ok, commit_seq)
            }
            OutboxRecordKind::Consumed { commit_seq } => {
                self.apply_consumed(record.generation, commit_seq)
            }
        }
    }

    fn apply_prior(&mut self, record: &OutboxRecord) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        match record.kind {
            OutboxRecordKind::Outcome {
                evidence: OutcomeEvidence::DispatchProof { .. },
                ..
            } if self.queue == Queue::External => Err(OutboxLedgerRefusal::ClaimClosed),
            OutboxRecordKind::Outcome {
                evidence: OutcomeEvidence::DispatchProof { proof },
                ok,
                outcome_digest,
                commit_seq,
            } => self.attach_dispatch_outcome(
                record.generation,
                proof,
                ok,
                outcome_digest,
                commit_seq,
            ),
            OutboxRecordKind::Reconciliation {
                decision: decision @ ReconciliationDecision::ConfirmedOutcome { ok, outcome_digest },
                commit_seq,
            } => self.confirm_prior_generation_outcome(
                record.generation,
                decision,
                ok,
                outcome_digest,
                commit_seq,
            ),
            OutboxRecordKind::Compensation { ok, commit_seq } => {
                self.apply_compensation(record.generation, ok, commit_seq)
            }
            OutboxRecordKind::CrashObserved => {
                if self.is_terminal() {
                    return Err(OutboxLedgerRefusal::Terminal);
                }
                self.apply_prior_crash(record.generation)
            }
            OutboxRecordKind::Requested { .. }
            | OutboxRecordKind::Dispatched { .. }
            | OutboxRecordKind::ClaimClosed { .. }
            | OutboxRecordKind::Outcome {
                evidence: OutcomeEvidence::Resolved,
                ..
            }
            | OutboxRecordKind::RestoreFenced { .. }
            | OutboxRecordKind::Reconciliation {
                decision:
                    ReconciliationDecision::AuthorizeReissue { .. }
                    | ReconciliationDecision::RequireCompensation
                    | ReconciliationDecision::NotDispatched,
                ..
            }
            | OutboxRecordKind::Consumed { .. } => {
                if self.is_terminal() {
                    Err(OutboxLedgerRefusal::Terminal)
                } else {
                    Err(OutboxLedgerRefusal::StaleGeneration)
                }
            }
        }
    }

    fn active_fence(&self) -> Option<u64> {
        self.fence
            .filter(|fenced_at| self.active.generation <= *fenced_at)
    }

    fn generation_mut(&mut self, generation: u64) -> Option<&mut GenerationRecord> {
        if generation == self.active.generation {
            Some(&mut self.active)
        } else {
            self.prior_generations.get_mut(&generation)
        }
    }

    fn apply_requested(
        &mut self,
        generation: u64,
        queue: Queue,
        payload_digest: OutboxDigest,
        dedup_contract: ProviderDedupContract,
        commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if self.compensation.is_some() {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        if queue != self.queue {
            return Err(OutboxLedgerRefusal::QueueChanged);
        }

        let authorized = self.authorized_reissue
            == Some(ReissueAuthorization {
                from_generation: self.active.generation,
                next_generation: generation,
            });
        if self.queue == Queue::External {
            if !authorized {
                return Err(
                    OutboxLedgerRefusal::AmbiguousDispatchRequiresReconciliation {
                        generation: self.active.generation,
                    },
                );
            }
            if payload_digest != self.active.payload_digest
                || dedup_contract != self.active.dedup_contract
            {
                return Err(OutboxLedgerRefusal::PayloadDiverged);
            }
            if self.active.outcome().is_some() {
                return Err(OutboxLedgerRefusal::NotPending);
            }
        }
        if let Some(fenced_at) = self.active_fence() {
            if !authorized || generation <= fenced_at {
                return Err(OutboxLedgerRefusal::Fenced { fenced_at });
            }
        } else if self.active.is_ambiguous_dispatch() {
            let idempotent_retry_ok = self.active.dedup_contract
                == ProviderDedupContract::OperationKeyIdempotent
                && dedup_contract == ProviderDedupContract::OperationKeyIdempotent
                && self.active.payload_digest == payload_digest;
            if !authorized && !idempotent_retry_ok {
                return Err(
                    OutboxLedgerRefusal::AmbiguousDispatchRequiresReconciliation {
                        generation: self.active.generation,
                    },
                );
            }
        } else if self.active.outcome().is_some_and(|outcome| outcome.ok) {
            return Err(OutboxLedgerRefusal::NotPending);
        }

        let next = GenerationRecord {
            generation,
            queue,
            payload_digest,
            dedup_contract,
            enqueue_commit_seq: commit_seq,
            lifecycle: GenerationLifecycle::Requested,
            restore_fence: GenerationFenceState::Unfenced,
            reconciliations: Vec::new(),
        };
        let previous = std::mem::replace(&mut self.active, next);
        self.prior_generations.insert(previous.generation, previous);
        self.authorized_reissue = None;
        Ok(ApplyStatus::Applied)
    }

    fn apply_dispatched(
        &mut self,
        generation: u64,
        claim_commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if generation != self.active.generation {
            return Err(OutboxLedgerRefusal::StaleGeneration);
        }
        if self.queue == Queue::Parked {
            return Err(OutboxLedgerRefusal::ParkedCannotDispatch);
        }
        if self.compensation.is_some() {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        if let Some(fenced_at) = self.active_fence() {
            return Err(OutboxLedgerRefusal::Fenced { fenced_at });
        }
        if self.queue == Queue::External
            && self
                .prior_generations
                .values()
                .any(|prior| prior.outcome().is_some_and(|outcome| outcome.ok))
        {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        match self.active.lifecycle {
            GenerationLifecycle::Requested => {
                self.active.lifecycle = GenerationLifecycle::Dispatched {
                    proof: DispatchProof {
                        operation: self.operation,
                        generation,
                        claim_commit_seq,
                    },
                };
                Ok(ApplyStatus::Applied)
            }
            GenerationLifecycle::Dispatched { .. }
            | GenerationLifecycle::OutcomeUnknown { .. }
            | GenerationLifecycle::Resolved {
                dispatch: Some(_), ..
            }
            | GenerationLifecycle::Consumed {
                dispatch: Some(_), ..
            } => Err(OutboxLedgerRefusal::AlreadyClaimed),
            GenerationLifecycle::Resolved { dispatch: None, .. }
            | GenerationLifecycle::Consumed { dispatch: None, .. }
            | GenerationLifecycle::Withdrawn { .. } => Err(OutboxLedgerRefusal::NotPending),
        }
    }

    fn apply_active_outcome(
        &mut self,
        generation: u64,
        evidence: OutcomeEvidence,
        ok: bool,
        outcome_digest: OutboxDigest,
        commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if generation > self.active.generation {
            return Err(OutboxLedgerRefusal::UnknownGeneration);
        }
        if self.compensation.is_some() {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        if let Some(fenced_at) = self.active_fence() {
            return Err(OutboxLedgerRefusal::Fenced { fenced_at });
        }
        if self.queue == Queue::External {
            if evidence == OutcomeEvidence::Resolved {
                return Err(OutboxLedgerRefusal::NotPending);
            }
            if self.active.is_outcome_unknown() {
                return Err(OutboxLedgerRefusal::ClaimClosed);
            }
        }
        match evidence {
            OutcomeEvidence::DispatchProof { proof } => {
                self.attach_dispatch_outcome(generation, proof, ok, outcome_digest, commit_seq)
            }
            OutcomeEvidence::Resolved => {
                if self.active.dispatch().is_some() {
                    return Err(OutboxLedgerRefusal::NotPending);
                }
                if let Some(existing) = self.active.outcome() {
                    if existing.source == OutcomeSource::Resolved
                        && existing.ok == ok
                        && existing.outcome_digest == outcome_digest
                    {
                        return Ok(ApplyStatus::IdempotentDuplicate);
                    }
                    return Err(OutboxLedgerRefusal::OutcomeDiverged);
                }
                self.active.lifecycle = GenerationLifecycle::Resolved {
                    dispatch: None,
                    outcome: RecordedOutcome {
                        source: OutcomeSource::Resolved,
                        ok,
                        outcome_digest,
                        commit_seq,
                    },
                };
                Ok(ApplyStatus::Applied)
            }
        }
    }

    fn attach_dispatch_outcome(
        &mut self,
        generation: u64,
        proof: DispatchProof,
        ok: bool,
        outcome_digest: OutboxDigest,
        commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        let operation = self.operation;
        let Some(gen_rec) = self.generation_mut(generation) else {
            return Err(OutboxLedgerRefusal::UnknownGeneration);
        };
        if proof.operation != operation
            || proof.generation != generation
            || gen_rec.dispatch() != Some(proof)
        {
            return Err(OutboxLedgerRefusal::InvalidDispatchProof);
        }
        let source = OutcomeSource::DispatchProof {
            claim_commit_seq: proof.claim_commit_seq,
        };
        if let Some(existing) = gen_rec.outcome() {
            if existing.source == source
                && existing.ok == ok
                && existing.outcome_digest == outcome_digest
            {
                return Ok(ApplyStatus::IdempotentDuplicate);
            }
            return Err(OutboxLedgerRefusal::OutcomeDiverged);
        }
        gen_rec.lifecycle = GenerationLifecycle::Resolved {
            dispatch: Some(proof),
            outcome: RecordedOutcome {
                source,
                ok,
                outcome_digest,
                commit_seq,
            },
        };
        Ok(ApplyStatus::Applied)
    }

    fn confirm_prior_generation_outcome(
        &mut self,
        generation: u64,
        decision: ReconciliationDecision,
        ok: bool,
        outcome_digest: OutboxDigest,
        commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        let Some(gen_rec) = self.prior_generations.get_mut(&generation) else {
            return Err(OutboxLedgerRefusal::UnknownGeneration);
        };
        let dispatch = gen_rec.dispatch();
        let maybe_sent = self.queue == Queue::External && gen_rec.fenced_commit_seq().is_some();
        if dispatch.is_none() && !maybe_sent {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        if let Some(existing) = gen_rec.outcome() {
            if existing.ok != ok || existing.outcome_digest != outcome_digest {
                return Err(OutboxLedgerRefusal::OutcomeDiverged);
            }
            if gen_rec.has_reconciled_outcome() {
                return Ok(ApplyStatus::IdempotentDuplicate);
            }
        } else {
            gen_rec.lifecycle = GenerationLifecycle::Resolved {
                dispatch,
                outcome: RecordedOutcome {
                    source: OutcomeSource::Reconciliation,
                    ok,
                    outcome_digest,
                    commit_seq,
                },
            };
        }
        gen_rec.restore_fence = gen_rec.restore_fence.mark_reconciled();
        gen_rec.reconciliations.push(ReconciliationEntry {
            decision,
            commit_seq,
        });
        Ok(ApplyStatus::Applied)
    }

    fn apply_prior_crash(&mut self, generation: u64) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if self.queue == Queue::External {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        let Some(gen_rec) = self.prior_generations.get_mut(&generation) else {
            return Err(OutboxLedgerRefusal::UnknownGeneration);
        };
        match gen_rec.lifecycle {
            GenerationLifecycle::Dispatched { proof } => {
                gen_rec.lifecycle = GenerationLifecycle::OutcomeUnknown { proof };
                Ok(ApplyStatus::Applied)
            }
            GenerationLifecycle::OutcomeUnknown { .. } => Ok(ApplyStatus::IdempotentDuplicate),
            GenerationLifecycle::Requested
            | GenerationLifecycle::Resolved { .. }
            | GenerationLifecycle::Consumed { .. }
            | GenerationLifecycle::Withdrawn { .. } => Err(OutboxLedgerRefusal::StaleGeneration),
        }
    }

    fn apply_active_crash(&mut self, generation: u64) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if self.queue == Queue::External {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        if generation != self.active.generation {
            return Err(OutboxLedgerRefusal::UnknownGeneration);
        }
        match self.active.lifecycle {
            GenerationLifecycle::Dispatched { proof } => {
                self.active.lifecycle = GenerationLifecycle::OutcomeUnknown { proof };
                Ok(ApplyStatus::Applied)
            }
            GenerationLifecycle::Requested
            | GenerationLifecycle::OutcomeUnknown { .. }
            | GenerationLifecycle::Resolved { .. }
            | GenerationLifecycle::Consumed { .. }
            | GenerationLifecycle::Withdrawn { .. } => Ok(ApplyStatus::IdempotentDuplicate),
        }
    }

    fn apply_claim_closed(&mut self, generation: u64) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if generation != self.active.generation {
            return Err(OutboxLedgerRefusal::UnknownGeneration);
        }
        if self.queue != Queue::External || self.compensation.is_some() {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        if let Some(fenced_at) = self.active_fence() {
            return Err(OutboxLedgerRefusal::Fenced { fenced_at });
        }
        match self.active.lifecycle {
            GenerationLifecycle::Dispatched { proof } => {
                self.active.lifecycle = GenerationLifecycle::OutcomeUnknown { proof };
                Ok(ApplyStatus::Applied)
            }
            GenerationLifecycle::OutcomeUnknown { .. } => Ok(ApplyStatus::IdempotentDuplicate),
            GenerationLifecycle::Requested
            | GenerationLifecycle::Resolved { .. }
            | GenerationLifecycle::Consumed { .. }
            | GenerationLifecycle::Withdrawn { .. } => Err(OutboxLedgerRefusal::NotPending),
        }
    }

    fn apply_not_dispatched(
        &mut self,
        commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if let Some(fenced_at) = self.active_fence() {
            return Err(OutboxLedgerRefusal::Fenced { fenced_at });
        }
        if self.queue == Queue::Parked || self.active.lifecycle != GenerationLifecycle::Requested {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        if let Some(unsettled) = self.prior_generations.values().find(|prior| {
            prior.outcome().is_none()
                && (prior.dispatch().is_some() || prior.fenced_commit_seq().is_some())
        }) {
            return Err(
                OutboxLedgerRefusal::AmbiguousDispatchRequiresReconciliation {
                    generation: unsettled.generation,
                },
            );
        }
        self.active.lifecycle = GenerationLifecycle::Withdrawn { commit_seq };
        self.active.reconciliations.push(ReconciliationEntry {
            decision: ReconciliationDecision::NotDispatched,
            commit_seq,
        });
        Ok(ApplyStatus::Applied)
    }

    fn apply_restore_fenced(
        &mut self,
        generation: u64,
        commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if generation != self.active.generation {
            return Err(OutboxLedgerRefusal::StaleGeneration);
        }
        if self.compensation.is_some() {
            return Ok(ApplyStatus::IdempotentDuplicate);
        }
        self.fence = Some(
            self.fence
                .map_or(generation, |existing| existing.max(generation)),
        );
        self.authorized_reissue = None;
        self.active.restore_fence = self.active.restore_fence.mark_fenced(commit_seq);
        Ok(ApplyStatus::Applied)
    }

    fn apply_reconciliation(
        &mut self,
        generation: u64,
        decision: ReconciliationDecision,
        commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if generation != self.active.generation {
            return Err(OutboxLedgerRefusal::StaleGeneration);
        }
        if self.compensation.is_some() {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        let active_fence = self.active_fence();
        if decision != ReconciliationDecision::NotDispatched {
            self.may_decide(active_fence, commit_seq)?;
        }

        match decision {
            ReconciliationDecision::ConfirmedOutcome { ok, outcome_digest } => {
                if let Some(existing) = self.active.outcome() {
                    if existing.ok != ok || existing.outcome_digest != outcome_digest {
                        return Err(OutboxLedgerRefusal::OutcomeDiverged);
                    }
                    if self.active.has_reconciled_outcome() {
                        return Ok(ApplyStatus::IdempotentDuplicate);
                    }
                } else {
                    self.active.lifecycle = GenerationLifecycle::Resolved {
                        dispatch: self.active.dispatch(),
                        outcome: RecordedOutcome {
                            source: OutcomeSource::Reconciliation,
                            ok,
                            outcome_digest,
                            commit_seq,
                        },
                    };
                }
                self.active.restore_fence = self.active.restore_fence.mark_reconciled();
                self.active.reconciliations.push(ReconciliationEntry {
                    decision,
                    commit_seq,
                });
                Ok(ApplyStatus::Applied)
            }
            ReconciliationDecision::AuthorizeReissue { next_generation } => {
                if next_generation <= self.active.generation {
                    return Err(OutboxLedgerRefusal::StaleGeneration);
                }
                if self.queue == Queue::External
                    && generation.checked_add(1) != Some(next_generation)
                {
                    return Err(OutboxLedgerRefusal::UnknownGeneration);
                }
                if let Some(fenced_at) = active_fence
                    && next_generation <= fenced_at
                {
                    return Err(OutboxLedgerRefusal::Fenced { fenced_at });
                }
                self.authorized_reissue = Some(ReissueAuthorization {
                    from_generation: generation,
                    next_generation,
                });
                self.active.reconciliations.push(ReconciliationEntry {
                    decision,
                    commit_seq,
                });
                Ok(ApplyStatus::Applied)
            }
            ReconciliationDecision::RequireCompensation => {
                self.compensation = Some(CompensationStatus::Pending {
                    for_generation: generation,
                    attempts: 0,
                });
                self.active.reconciliations.push(ReconciliationEntry {
                    decision,
                    commit_seq,
                });
                Ok(ApplyStatus::Applied)
            }
            ReconciliationDecision::NotDispatched => self.apply_not_dispatched(commit_seq),
        }
    }

    fn may_decide(
        &self,
        active_fence: Option<u64>,
        commit_seq: u64,
    ) -> Result<(), OutboxLedgerRefusal> {
        if active_fence.is_none() && !self.active.is_ambiguous_dispatch() {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        if self.queue == Queue::External
            && active_fence.is_none()
            && !self.active.is_outcome_unknown()
        {
            return Err(OutboxLedgerRefusal::ClaimOpen);
        }
        if let Some(fenced_at) = active_fence
            && self
                .active
                .fenced_commit_seq()
                .is_some_and(|fence_seq| commit_seq <= fence_seq)
        {
            return Err(OutboxLedgerRefusal::Fenced { fenced_at });
        }
        Ok(())
    }

    fn apply_compensation(
        &mut self,
        generation: u64,
        ok: bool,
        commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        match self.compensation {
            Some(CompensationStatus::Compensated { .. }) => Err(OutboxLedgerRefusal::Terminal),
            Some(CompensationStatus::Pending {
                for_generation,
                attempts,
            }) => {
                if generation != for_generation {
                    return Err(OutboxLedgerRefusal::StaleGeneration);
                }
                self.compensation = Some(if ok {
                    CompensationStatus::Compensated {
                        for_generation,
                        commit_seq,
                    }
                } else {
                    CompensationStatus::Pending {
                        for_generation,
                        attempts: attempts.saturating_add(1),
                    }
                });
                Ok(ApplyStatus::Applied)
            }
            None => {
                if generation != self.active.generation || self.active_fence().is_none() {
                    return Err(OutboxLedgerRefusal::NotPending);
                }
                self.compensation = Some(if ok {
                    CompensationStatus::Compensated {
                        for_generation: generation,
                        commit_seq,
                    }
                } else {
                    CompensationStatus::Pending {
                        for_generation: generation,
                        attempts: 1,
                    }
                });
                Ok(ApplyStatus::Applied)
            }
        }
    }

    fn apply_consumed(
        &mut self,
        generation: u64,
        commit_seq: u64,
    ) -> Result<ApplyStatus, OutboxLedgerRefusal> {
        if generation != self.active.generation {
            return Err(OutboxLedgerRefusal::StaleGeneration);
        }
        if self.compensation.is_some() {
            return Err(OutboxLedgerRefusal::NotPending);
        }
        let GenerationLifecycle::Resolved { dispatch, outcome } = self.active.lifecycle else {
            return Err(OutboxLedgerRefusal::NotPending);
        };
        if let Some(fenced_at) = self.active_fence()
            && !self.active.has_reconciled_outcome()
        {
            return Err(OutboxLedgerRefusal::Fenced { fenced_at });
        }
        self.active.lifecycle = GenerationLifecycle::Consumed {
            dispatch,
            outcome,
            consumed_commit_seq: commit_seq,
        };
        Ok(ApplyStatus::Applied)
    }
}
