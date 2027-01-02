use norn_kernel::world::outbox::{OutboxEvent, OutboxRefusal, OutboxState, Queue, step};
use norn_kernel::world::outbox_ledger::{
    DispatchProof, OutboxLedgerRefusal, ProviderDedupContract, ReconciliationDecision,
};
use norn_kernel::{
    CellCommit, Command, CommandId, CommitError, Effect, FactKey, FactMutation, FactVersion,
    FactWrite, Generation, Performed,
};
use serde::{Serialize, de::DeserializeOwned};

use super::{SqliteCell, at, from_runtime, to_runtime};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::store::{CommitOutcome, EffectRow, MAIN_WORLD, SystemWrite};

#[derive(Debug, Clone, PartialEq)]
pub enum ClaimOutcome<C, I> {
    Empty,
    HeadFenced {
        command: CommandId,
        fenced_at: Generation,
    },
    Fresh(Command<C>),
    Recorded {
        command: Command<C>,
        performed: Performed<I>,
    },
    OutcomeUnknown(Command<C>),
}

impl<E, C: DeserializeOwned, I: DeserializeOwned, S: SqlEngine> SqliteCell<E, C, I, S> {
    pub fn claim_head(
        &mut self,
        id: &CommandId,
        generation: Generation,
    ) -> Result<ClaimOutcome<C, I>, CellError> {
        self.claim_matching_head(Some((id, generation)))
    }

    pub fn claim_perform(&mut self) -> Result<ClaimOutcome<C, I>, CellError> {
        self.claim_matching_head(None)
    }

    fn claim_matching_head(
        &mut self,
        expected: Option<(&CommandId, Generation)>,
    ) -> Result<ClaimOutcome<C, I>, CellError> {
        let row = self.store.read().head_command()?;
        if let Some((id, generation)) = expected
            && !row.as_ref().is_some_and(|head| {
                head.command.command_id == id.0 && head.command.generation == generation.0
            })
        {
            return Err(CellError::PerformClaimNotPending {
                command_id: id.0.clone(),
                generation: generation.0,
            });
        }
        let Some(row) = row else {
            return Ok(ClaimOutcome::Empty);
        };
        let generation = row.command.generation;
        let not_pending = |id: &str| CellError::PerformClaimNotPending {
            command_id: id.to_owned(),
            generation,
        };
        let ledger = self
            .store
            .read()
            .outbox_ledger(&row.command.command_id)?
            .ok_or_else(|| not_pending(&row.command.command_id))?;
        let mut state = ledger.head_projection().state;
        if let crate::outbox_generations::RestoreFence::FencedAt {
            generation: fenced_at,
        } = self.store.restore_fence(&row.command.command_id)?
            && !ledger.active().has_reconciled_outcome()
        {
            state = OutboxState::ReconciliationRequired { fenced_at };
        }
        let Err(refusal) = step(state, generation, OutboxEvent::Claim { generation }) else {
            let command: Command<C> = from_runtime(&row.command.command)?;
            self.store.apply_system(
                &at(&self.scope, MAIN_WORLD, self.now.as_millis()),
                SystemWrite::Effect(EffectRow::ClaimPerform {
                    command_id: row.command.command_id,
                    generation: row.command.generation,
                }),
            )?;
            return Ok(ClaimOutcome::Fresh(command));
        };
        if let OutboxRefusal::Fenced { fenced_at } = refusal {
            tracing::warn!(command_id = %row.command.command_id, "restored command fenced pending external-effect reconciliation");
            return Ok(ClaimOutcome::HeadFenced {
                command: CommandId(row.command.command_id),
                fenced_at: Generation(fenced_at),
            });
        }
        let command: Command<C> = from_runtime(&row.command.command)?;
        match state {
            OutboxState::Succeeded | OutboxState::Failed => {
                let result = row
                    .result
                    .as_ref()
                    .ok_or_else(|| not_pending(&command.id.0))?;
                Ok(ClaimOutcome::Recorded {
                    performed: Performed {
                        command: command.id.clone(),
                        generation: command.generation,
                        input: from_runtime(result)?,
                    },
                    command,
                })
            }
            OutboxState::Dispatched { .. } | OutboxState::OutcomeUnknown { .. } => {
                self.store.refuse_perform_in_fork()?;
                Ok(ClaimOutcome::OutcomeUnknown(command))
            }
            OutboxState::Requested
            | OutboxState::ReconciliationRequired { .. }
            | OutboxState::CompensationPending { .. }
            | OutboxState::Compensated
            | OutboxState::Withdrawn { .. }
            | OutboxState::Consumed { .. } => Err(not_pending(&command.id.0)),
        }
    }
}

impl<E, C, I: Serialize, S: SqlEngine> SqliteCell<E, C, I, S> {
    pub fn reconcile_outbox(
        &mut self,
        command: &CommandId,
        generation: Generation,
        decision: ReconciliationDecision,
        confirmed_outcome: Option<&I>,
    ) -> Result<CommitOutcome, CellError> {
        let outcome = confirmed_outcome.map(to_runtime).transpose()?;
        self.store.reconcile_outbox(
            &self.scope,
            self.now.as_millis(),
            &command.0,
            generation.0,
            decision,
            outcome.as_ref(),
        )
    }

    pub fn record_late_outcome(
        &mut self,
        command: &CommandId,
        proof: DispatchProof,
        ok: bool,
        input: &I,
    ) -> Result<CommitOutcome, CellError> {
        self.store.record_late_outcome(
            &self.scope,
            self.now.as_millis(),
            &command.0,
            proof,
            ok,
            &to_runtime(input)?,
        )
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S> {
    pub fn record_outbox_compensation(
        &mut self,
        command: &CommandId,
        generation: Generation,
        ok: bool,
    ) -> Result<CommitOutcome, CellError> {
        self.store.record_outbox_compensation(
            &self.scope,
            self.now.as_millis(),
            &command.0,
            generation.0,
            ok,
        )
    }
}

impl<
    E: Serialize + 'static,
    C: Clone + Serialize + DeserializeOwned,
    I: Serialize + DeserializeOwned,
    S: SqlEngine,
> SqliteCell<E, C, I, S>
{
    pub fn reissue_idempotent_connector_command(
        &mut self,
        target: &CommandId,
    ) -> Result<Command<C>, CellError> {
        self.store.refuse_perform_in_fork()?;
        let (next_command, state_version, next_state) = self.plan_connector_reissue(target)?;
        let commit = CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new(
                    crate::function_receipt::FUNCTION_COMMAND_TYPE,
                    target.0.clone(),
                ),
                expected: state_version,
                mutation: FactMutation::Put {
                    values: norn_kernel::cell_host::JsonObject::from([(
                        "state".to_owned(),
                        to_runtime(&next_state)?,
                    )]),
                },
            }],
            effects: vec![Effect::Perform(next_command.clone())],
            ..CellCommit::empty()
        };
        let _receipt = self
            .commit_admitted(commit, crate::host::CommitOptions::default())
            .map_err(|err| {
                if let CommitError::Host(cell_error) = err {
                    cell_error
                } else {
                    CellError::Encoding(format!("connector reissue commit refused: {err}"))
                }
            })?;
        Ok(next_command)
    }

    fn plan_connector_reissue(
        &self,
        target: &CommandId,
    ) -> Result<
        (
            Command<C>,
            FactVersion,
            norn_kernel::result_reconciliation::CommandState,
        ),
        CellError,
    > {
        let reader = self.store.read();
        let Some(head) = reader
            .head_command()?
            .filter(|r| r.queue == Queue::Fifo && r.command.command_id == target.0)
        else {
            return Err(CellError::PerformClaimNotPending {
                command_id: target.0.clone(),
                generation: 0,
            });
        };
        let generation = head.command.generation;
        let refused = |refusal| CellError::OutboxLedgerRefused {
            command_id: target.0.clone(),
            generation,
            refusal,
        };
        let ledger =
            reader
                .outbox_ledger(&target.0)?
                .ok_or_else(|| CellError::PerformClaimNotPending {
                    command_id: target.0.clone(),
                    generation,
                })?;
        if let crate::outbox_generations::RestoreFence::FencedAt {
            generation: fenced_at,
        } = self.store.restore_fence(&target.0)?
            && !ledger.active().has_reconciled_outcome()
            && generation <= fenced_at
        {
            return Err(refused(OutboxLedgerRefusal::Fenced { fenced_at }));
        }
        if !ledger.active().is_ambiguous_dispatch() {
            return Err(refused(OutboxLedgerRefusal::NotPending));
        }
        let payload_obj = head
            .command
            .command
            .get("payload")
            .and_then(norn_ir::RuntimeValue::as_object)
            .ok_or_else(|| {
                CellError::Encoding("connector command payload must be an object".to_owned())
            })?;
        let binding = norn_kernel::connector_function::parse_pinned_binding(payload_obj)
            .map_err(CellError::Encoding)?
            .ok_or_else(|| {
                refused(OutboxLedgerRefusal::AmbiguousDispatchRequiresReconciliation { generation })
            })?;
        if ledger.active().dedup_contract != ProviderDedupContract::OperationKeyIdempotent
            || norn_kernel::connector_function::dedup_contract_of(&binding)
                != ProviderDedupContract::OperationKeyIdempotent
        {
            return Err(refused(
                OutboxLedgerRefusal::AmbiguousDispatchRequiresReconciliation { generation },
            ));
        }
        let state_record = reader
            .object(
                MAIN_WORLD,
                crate::function_receipt::FUNCTION_COMMAND_TYPE,
                &target.0,
            )?
            .ok_or_else(|| refused(OutboxLedgerRefusal::NotPending))?;
        let state: norn_kernel::result_reconciliation::CommandState = state_record
            .values
            .get("state")
            .and_then(|v| norn_ir::runtime::decode(v).ok())
            .ok_or_else(|| CellError::Encoding("invalid norn.FunctionCommand state".to_owned()))?;
        if state.generation.0 != generation || state.cancelled || state.accepted.is_some() {
            return Err(refused(OutboxLedgerRefusal::StaleGeneration));
        }
        let next_generation = state
            .generation
            .checked_next()
            .ok_or(CellError::OutOfRange("generation"))?;
        let reschedules = state
            .reschedules
            .checked_add(1)
            .ok_or(CellError::OutOfRange("reschedules"))?;
        let mut next_command: Command<C> = from_runtime(&head.command.command)?;
        next_command.generation = next_generation;
        Ok((
            next_command,
            FactVersion(state_record.version),
            norn_kernel::result_reconciliation::CommandState {
                generation: next_generation,
                cancelled: false,
                accepted: None,
                reschedules,
            },
        ))
    }
}
