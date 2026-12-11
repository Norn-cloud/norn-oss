//! & D1: perform claims, durable reconciliation, and late-outcome
//! attachment over the immutable per-generation outbox ledger.
//!
//! A claim reads one FIFO row, replays its
//! [`norn_kernel::world::outbox_ledger::OperationLedger`] from
//! `_norn_outbox_record` to derive its
//! [`norn_kernel::world::outbox_ledger::HeadProjection`], and applies
//! [`OutboxEvent::Claim`] through the kernel's total [`step`]. Each answer is
//! its own [`ClaimOutcome`] variant: an empty queue is never confused with a
//! head a restore fenced, and a reconciled claim names its target rather than
//! taking whatever is at the head.

use norn_kernel::world::outbox::{OutboxEvent, OutboxRefusal, OutboxState, Queue, step};
use norn_kernel::world::outbox_ledger::{
    DispatchProof, OutboxLedgerRefusal, ProviderDedupContract, ReconciliationDecision,
};
use norn_kernel::{
    CellCommit, Command, CommandId, CommitError, Effect, FactKey, FactMutation, FactVersion,
    FactWrite, Generation, Performed,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{SqliteCell, at, from_runtime, to_runtime};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::read::PendingCommand;
use crate::store::{CommitOutcome, MAIN_WORLD, SystemWrite};

/// What a perform claim found at a FIFO outbox command.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaimOutcome<C, I> {
    /// No FIFO command is pending.
    Empty,
    /// The head is fenced by a restore at `fenced_at` until ledgered
    /// reconciliation authorizes a later generation; it blocks the queue.
    HeadFenced {
        /// The fenced command.
        command: CommandId,
        /// The generation the restore fenced.
        fenced_at: Generation,
    },
    /// This generation was durably claimed by this call and may be dispatched.
    Fresh(Command<C>),
    /// A result was already recorded and must be redelivered without dispatch.
    Recorded {
        /// The command whose result was recorded.
        command: Command<C>,
        /// The recorded result delivery.
        performed: Performed<I>,
    },
    /// A prior process durably claimed this generation, but no result was
    /// recorded before it stopped. The external outcome must be reconciled.
    OutcomeUnknown(Command<C>),
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    C: DeserializeOwned,
    I: DeserializeOwned,
{
    /// Inspect and durably claim the FIFO outbox head before external
    /// dispatch.
    ///
    /// A restored perform fence takes precedence over both a saved result and
    /// a saved claim unless durable reconciliation confirmed the fenced
    /// generation's outcome. A fresh command is returned only after the claim's
    /// zero-event commit and export-journal record are durable.
    ///
    /// # Errors
    ///
    /// SQLite or decode errors, or an outbox race that invalidates the claim
    /// before its commit.
    pub fn claim_perform(&mut self) -> Result<ClaimOutcome<C, I>, CellError> {
        let Some(head) = self.store.read().head_command()? else {
            return Ok(ClaimOutcome::Empty);
        };
        self.claim_row(head, None)
    }

    /// Claim `target` at exactly `generation`, the later generation the
    /// host's ledgered reconciliation policy authorized past a restore fence.
    /// The fence itself remains intact; a new restore fences this generation
    /// again. Callers must durably reconcile (`AuthorizeReissue`) and enqueue
    /// `generation` before invoking this method. It never claims another command.
    ///
    /// # Errors
    /// [`CellError::PerformClaimNotPending`] unless `target` at `generation`
    /// is the FIFO head; store or decode errors, as for
    /// [`Self::claim_perform`].
    pub fn claim_reconciled_perform(
        &mut self,
        target: &CommandId,
        generation: Generation,
    ) -> Result<ClaimOutcome<C, I>, CellError> {
        let head = self.store.read().head_command()?.filter(|head| {
            head.queue == Queue::Fifo
                && head.command.command_id == target.0
                && head.command.generation == generation.0
        });
        let Some(head) = head else {
            return Err(CellError::PerformClaimNotPending {
                command_id: target.0.clone(),
                generation: generation.0,
            });
        };
        self.claim_row(head, Some(generation))
    }

    fn claim_row(
        &mut self,
        row: PendingCommand,
        reconciled: Option<Generation>,
    ) -> Result<ClaimOutcome<C, I>, CellError> {
        let generation = row.command.generation;
        let ledger = self
            .store
            .read()
            .outbox_ledger(&row.command.command_id)?
            .ok_or_else(|| CellError::PerformClaimNotPending {
                command_id: row.command.command_id.clone(),
                generation,
            })?;
        let projection = ledger.head_projection();
        let fence = self.store.restore_fence(&row.command.command_id)?;
        let mut state = projection.state;
        if let crate::outbox_generations::RestoreFence::FencedAt {
            generation: fenced_at,
        } = fence
            && !ledger.active().has_reconciled_outcome()
        {
            let lifted = reconciled.is_some_and(|authorized| {
                step(
                    OutboxState::ReconciliationRequired { fenced_at },
                    generation,
                    OutboxEvent::Reconciled {
                        generation: authorized.0,
                    },
                )
                .is_ok()
            });
            if !lifted {
                state = OutboxState::ReconciliationRequired { fenced_at };
            }
        }
        let Err(refusal) = step(state, generation, OutboxEvent::Claim { generation }) else {
            return self.commit_claim(row);
        };
        if let OutboxRefusal::Fenced { fenced_at } = refusal {
            tracing::warn!(command_id = %row.command.command_id, "restored command fenced pending external-effect reconciliation");
            return Ok(ClaimOutcome::HeadFenced {
                command: CommandId(row.command.command_id),
                fenced_at: Generation(fenced_at),
            });
        }
        let command: Command<C> = from_runtime(&row.command.command)?;
        match (refusal, state) {
            (_, OutboxState::Succeeded | OutboxState::Failed) => {
                let result =
                    row.result
                        .as_ref()
                        .ok_or_else(|| CellError::PerformClaimNotPending {
                            command_id: command.id.0.clone(),
                            generation,
                        })?;
                let performed = Performed {
                    command: command.id.clone(),
                    generation: command.generation,
                    input: from_runtime(result)?,
                };
                Ok(ClaimOutcome::Recorded { command, performed })
            }
            (_, OutboxState::Dispatched { .. } | OutboxState::OutcomeUnknown { .. }) => {
                self.store.refuse_perform_in_fork()?;
                Ok(ClaimOutcome::OutcomeUnknown(command))
            }
            (
                OutboxRefusal::StaleGeneration
                | OutboxRefusal::PayloadDiverged
                | OutboxRefusal::Fenced { .. }
                | OutboxRefusal::NotPending
                | OutboxRefusal::Terminal,
                OutboxState::Requested
                | OutboxState::ReconciliationRequired { .. }
                | OutboxState::CompensationPending { .. }
                | OutboxState::Compensated
                | OutboxState::Consumed { .. },
            ) => Err(CellError::PerformClaimNotPending {
                command_id: command.id.0,
                generation,
            }),
        }
    }

    /// Durably claim `row` with a zero-event commit before it is dispatched.
    fn commit_claim(&mut self, row: PendingCommand) -> Result<ClaimOutcome<C, I>, CellError> {
        let command: Command<C> = from_runtime(&row.command.command)?;
        let write = SystemWrite::ClaimPerform {
            command_id: row.command.command_id,
            generation: row.command.generation,
        };
        self.store
            .apply_system(&at(&self.scope, MAIN_WORLD, self.now.as_millis()), write)?;
        Ok(ClaimOutcome::Fresh(command))
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    I: Serialize,
{
    /// Durably record an outbox reconciliation decision (`D1`).
    ///
    /// # Errors
    ///
    /// `core.world.perform_forbidden` in a fork; [`CellError::OutboxLedgerRefused`]
    /// if the decision does not apply; encoding or SQLite errors.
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

    /// Durably attach a late or active outcome carrying `proof` to its
    /// original generation (`D1`), surviving export and restore.
    ///
    /// # Errors
    ///
    /// `core.world.perform_forbidden` in a fork; [`CellError::OutboxLedgerRefused`]
    /// on invalid proof or conflicting outcome; encoding or SQLite errors.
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
    /// Durably record a compensation attempt outcome for `(command, generation)` (`D1`).
    ///
    /// # Errors
    ///
    /// `core.world.perform_forbidden` in a fork; [`CellError::OutboxLedgerRefused`]
    /// if compensation is not pending; SQLite errors.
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

struct ReissuePlan<C> {
    next_command: Command<C>,
    state_version: FactVersion,
    next_state: norn_kernel::result_reconciliation::CommandState,
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: Serialize + 'static,
    C: Clone + Serialize + DeserializeOwned,
    I: Serialize + DeserializeOwned,
{
    /// Reissue an ambiguous FIFO connector command (`OutcomeUnknown`) at the
    /// next generation under a declared `operationKeyIdempotent` provider
    /// deduplication contract, atomically advancing its persisted
    /// `norn.FunctionCommand` state in the same commit.
    ///
    /// Fails closed (keeping unknown external outcomes fenced) when the command
    /// is restore-fenced, is not an ambiguous dispatch, lacks a qualified
    /// `operationKeyIdempotent` deduplication contract, or has no matching
    /// active `norn.FunctionCommand` state.
    ///
    /// # Errors
    /// `core.world.perform_forbidden` in a fork;
    /// [`CellError::OutboxLedgerRefused`] when fenced or lacking a qualified
    /// deduplication contract; [`CellError::PerformClaimNotPending`] when
    /// `target` is not the FIFO head; or commit/encoding/SQLite errors.
    pub fn reissue_idempotent_connector_command(
        &mut self,
        target: &CommandId,
    ) -> Result<Command<C>, CellError> {
        self.store.refuse_perform_in_fork()?;
        let plan = self.prepare_idempotent_connector_reissue(target)?;
        let encoded_state = norn_ir::runtime::encode(&plan.next_state)
            .map_err(|error| CellError::Encoding(error.to_string()))?;
        let state_values =
            norn_kernel::cell_host::JsonObject::from([("state".to_owned(), encoded_state)]);
        let commit = CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new(
                    crate::function_receipt::FUNCTION_COMMAND_TYPE,
                    target.0.clone(),
                ),
                expected: plan.state_version,
                mutation: FactMutation::Put {
                    values: state_values,
                },
            }],
            effects: vec![Effect::Perform(plan.next_command.clone())],
            ..CellCommit::empty()
        };
        let _receipt = self
            .commit_admitted(commit, crate::host::CommitOptions::default())
            .map_err(|error| {
                if let CommitError::Host(cell_error) = error {
                    cell_error
                } else {
                    CellError::Encoding(format!("connector reissue commit refused: {error}"))
                }
            })?;
        Ok(plan.next_command)
    }

    fn prepare_idempotent_connector_reissue(
        &self,
        target: &CommandId,
    ) -> Result<ReissuePlan<C>, CellError> {
        let reader = self.store.read();
        let Some(head) = reader
            .head_command()?
            .filter(|row| row.queue == Queue::Fifo && row.command.command_id == target.0)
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
        let Some(state_record) = reader.object(
            MAIN_WORLD,
            crate::function_receipt::FUNCTION_COMMAND_TYPE,
            &target.0,
        )?
        else {
            return Err(refused(OutboxLedgerRefusal::NotPending));
        };
        let state: norn_kernel::result_reconciliation::CommandState = state_record
            .values
            .get("state")
            .and_then(|value| norn_ir::runtime::decode(value).ok())
            .ok_or_else(|| CellError::Encoding("invalid norn.FunctionCommand state".to_owned()))?;
        if state.generation.0 != generation || state.cancelled || state.accepted.is_some() {
            return Err(refused(OutboxLedgerRefusal::StaleGeneration));
        }
        let next_generation = state
            .generation
            .checked_next()
            .ok_or(CellError::OutOfRange("generation"))?;
        let next_reschedules = state
            .reschedules
            .checked_add(1)
            .ok_or(CellError::OutOfRange("reschedules"))?;
        let mut next_command: Command<C> = from_runtime(&head.command.command)?;
        next_command.generation = next_generation;
        Ok(ReissuePlan {
            next_command,
            state_version: FactVersion(state_record.version),
            next_state: norn_kernel::result_reconciliation::CommandState {
                generation: next_generation,
                cancelled: false,
                accepted: None,
                reschedules: next_reschedules,
            },
        })
    }
}
