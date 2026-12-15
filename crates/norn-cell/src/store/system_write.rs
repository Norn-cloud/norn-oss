//! P3 (one write door): the engine's own writes, as a closed set.
//!
//! A business write reaches storage only through the governed door
//! ([`HostStore::commit_guarded_submitted`]), whose guard must hand back the
//! [`norn_kernel::CommitSeal`] that the kernel's shared admission check mints.
//! Everything else the engine writes is one of the [`SystemWrite`] variants
//! below: each takes a fixed, typed input and builds its batch here, so no
//! caller can hand the store an arbitrary batch. There is no raw, unchecked
//! commit in any build another crate links; the crate's own suites reach a raw
//! batch through `crate::test_door` (`#[cfg(test)]` only).
//!
//! Adding a variant is a reviewed edit: it widens what the engine writes
//! without the kernel check.
//!
//! ```compile_fail,E0599
//! // The raw, unchecked commit is gone.
//! use norn_cell::{HostStore, CommitBatch};
//! fn bypass(store: &mut HostStore) {
//!     let _ = store.commit_unchecked(&CommitBatch::default());
//! }
//! ```
//!
//! ```compile_fail,E0599
//! // So is its probed variant, outside this crate's own test build.
//! use norn_cell::{HostStore, CommitBatch};
//! fn bypass(store: &mut HostStore) {
//!     let _ = store.commit_probed_unchecked(&CommitBatch::default(), &mut |_| Ok(()));
//! }
//! ```
//!
//! ```compile_fail,E0599
//! // And a guarded commit whose guard admits anything.
//! use norn_cell::{HostStore, CommitBatch};
//! fn bypass(store: &mut HostStore) {
//!     let _ = store.commit_guarded_unchecked(
//!         &CommitBatch::default(),
//!         |_reader| Ok::<(), ()>(()),
//!         &mut |_| Ok(()),
//!     );
//! }
//! ```
//!
//! ```compile_fail,E0624
//! // The system writes are private to the engine.
//! use norn_cell::HostStore;
//! fn bypass(store: &mut HostStore) {
//!     let _ = store.apply_system_guarded(todo!(), |_| Ok(()), &mut |_| Ok(()));
//! }
//! ```
//!
//! ```compile_fail,E0624
//! // The governed door is private to the engine too.
//! use norn_cell::{HostStore, CommitBatch};
//! fn bypass(store: &mut HostStore) {
//!     let _ = store.commit_guarded_submitted(
//!         &CommitBatch::default(),
//!         None,
//!         None,
//!         |_reader| Err::<(norn_kernel::CommitSeal, (), Option<()>), ()>(()),
//!         &mut |_| Ok(()),
//!     );
//! }
//! ```

use norn_ir::RuntimeValue as Value;

use super::{
    CommitBatch, CommitOrigin, CommitOutcome, CommitPoint, Consumption, EffectRow, FactWriteRow,
    GuardedError, HostStore, MarkingDeclassification,
};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::read::HostReader;

/// Where and when a system write lands.
pub(crate) struct At<'a> {
    /// The world written.
    pub(crate) world: &'a str,
    /// The tenant scope the store is bound to.
    pub(crate) scope: &'a str,
    /// The commit's logical time.
    pub(crate) logical_time: u64,
}

/// One engine-internal write. A closed, reviewed set (see the [module](self)).
pub(crate) enum SystemWrite {
    /// A host projection's deterministic findings, once per idempotency key.
    HostEvents {
        /// The retry key.
        idempotency_key: String,
        /// The finding events.
        events: Vec<Value>,
    },
    /// One privacy receipt event (a reveal, a guarded model call), or a
    /// declassification with its receipt event.
    Privacy {
        /// The retry key.
        idempotency_key: String,
        /// The receipt event.
        event: Value,
        /// The declassification the event records, if any.
        declassification: Option<Box<MarkingDeclassification>>,
    },
    /// One quantity operation; an Expire consumes its timer incarnation.
    Quantity {
        /// The retry key.
        idempotency_key: String,
        /// The operation.
        request: Box<norn_ir::quantity_ledger::QuantityRequest>,
        /// The due timer (id, incarnation) an Expire consumes.
        timer: Option<(String, u64)>,
    },
    /// Durably claim the outbox head generation before external dispatch.
    ClaimPerform {
        /// The head command.
        command_id: String,
        /// Its generation.
        generation: u64,
    },
    /// Durably record an outbox reconciliation decision (D1).
    ReconcileOutbox {
        /// The command being reconciled.
        command_id: String,
        /// The generation being reconciled.
        generation: u64,
        /// The durable reconciliation decision.
        decision: norn_kernel::world::outbox_ledger::ReconciliationDecision,
        /// Optional confirmed outcome payload when `decision` is
        /// `ConfirmedOutcome`.
        confirmed_outcome: Option<Value>,
        /// Optional restore-fence generation active when committed.
        fenced_at: Option<u64>,
    },
    /// Durably record a compensation attempt outcome for an outbox operation (D1).
    RecordCompensation {
        /// The command being compensated.
        command_id: String,
        /// The generation being compensated.
        generation: u64,
        /// Whether compensation completed.
        ok: bool,
        /// Optional restore-fence generation active when committed.
        fenced_at: Option<u64>,
    },
    /// Durably attach an external outcome verified by `proof` (`D1`).
    RecordLateOutcome {
        /// The command id.
        command_id: String,
        /// Exact immutable claim proof of the generation that produced this outcome.
        proof: norn_kernel::world::outbox_ledger::DispatchProof,
        /// Whether the external outcome succeeded.
        ok: bool,
        /// The external outcome payload.
        outcome: Value,
    },
    /// Fixed provisioning rows (the demo canon, recorded K1 conversions).
    Provision {
        /// The retry key, for a load that runs once.
        idempotency_key: Option<String>,
        /// The rows.
        writes: Vec<FactWriteRow>,
    },
    /// A dataset manifest's ledger event (MANIFEST-COMMIT-1).
    DatasetManifest {
        /// The request's retry key.
        idempotency_key: Option<String>,
        /// The manifest event.
        event: Value,
    },
    /// One restatement slot incarnation (OUTPUT-ATOMIC).
    RestatementSlot {
        /// The slot row.
        write: Box<FactWriteRow>,
        /// Its lifecycle transition, if any.
        transition: Option<Box<norn_ir::FactChange>>,
    },
}

impl SystemWrite {
    fn outbox_effects(self) -> Vec<EffectRow> {
        match self {
            Self::ClaimPerform {
                command_id,
                generation,
            } => vec![EffectRow::ClaimPerform {
                command_id,
                generation,
            }],
            Self::ReconcileOutbox {
                command_id,
                generation,
                decision,
                confirmed_outcome,
                fenced_at,
            } => vec![EffectRow::ReconcileOutbox {
                command_id,
                generation,
                decision,
                confirmed_outcome,
                fenced_at,
            }],
            Self::RecordCompensation {
                command_id,
                generation,
                ok,
                fenced_at,
            } => vec![EffectRow::RecordCompensation {
                command_id,
                generation,
                ok,
                fenced_at,
            }],
            Self::RecordLateOutcome {
                command_id,
                proof,
                ok,
                outcome,
            } => vec![EffectRow::RecordLateOutcome {
                command_id,
                proof,
                ok,
                outcome,
            }],
            Self::HostEvents { .. }
            | Self::Privacy { .. }
            | Self::Quantity { .. }
            | Self::Provision { .. }
            | Self::DatasetManifest { .. }
            | Self::RestatementSlot { .. } => Vec::new(),
        }
    }

    /// The batch this write commits at `at`.
    fn batch(self, at: &At<'_>) -> Result<CommitBatch, CellError> {
        let mut batch = CommitBatch {
            world: at.world.to_owned(),
            scope: at.scope.to_owned(),
            logical_time: at.logical_time,
            ..CommitBatch::default()
        };
        match self {
            Self::HostEvents {
                idempotency_key,
                events,
            } => {
                batch.idempotency_key = Some(idempotency_key);
                batch.events = events;
            }
            Self::Privacy {
                idempotency_key,
                event,
                declassification,
            } => {
                batch.idempotency_key = Some(idempotency_key);
                batch.events = vec![event];
                batch.marking_declassifications =
                    declassification.into_iter().map(|change| *change).collect();
            }
            Self::Quantity {
                idempotency_key,
                request,
                timer,
            } => {
                batch.idempotency_key = Some(idempotency_key);
                batch.quantity = Some((*request).into());
                batch.consumes = timer.map(|(timer_id, incarnation)| Consumption::Timer {
                    timer_id,
                    incarnation,
                });
            }
            write @ (Self::ClaimPerform { .. }
            | Self::ReconcileOutbox { .. }
            | Self::RecordCompensation { .. }
            | Self::RecordLateOutcome { .. }) => {
                batch.effects = write.outbox_effects();
            }
            Self::Provision {
                idempotency_key,
                writes,
            } => {
                batch.idempotency_key = idempotency_key;
                batch.writes = writes;
            }
            Self::DatasetManifest {
                idempotency_key,
                event,
            } => {
                batch.idempotency_key = idempotency_key;
                batch.events = vec![event];
            }
            Self::RestatementSlot { write, transition } => {
                if !matches!(*write, FactWriteRow::Put { .. }) {
                    return Err(CellError::Encoding(
                        "a restatement slot is written whole".to_owned(),
                    ));
                }
                batch.writes = vec![*write];
                batch.facts = transition.into_iter().map(|change| *change).collect();
            }
        }
        Ok(batch)
    }
}

/// Cached immutable cell metadata and latest head state keyed by the
/// connection's `(total_changes, external_data_version)` revision.
#[derive(Debug, Clone)]
pub(crate) struct CommitStateCache {
    pub(crate) revision: (u64, u64),
    pub(crate) commit_seq: u64,
    pub(crate) ledger_seq: u64,
    pub(crate) ledger_hash: String,
    pub(crate) clock_floor: u64,
    pub(crate) export_prev_hash: String,
    pub(crate) store_format: String,
    pub(crate) bindings: std::collections::BTreeMap<String, String>,
    pub(crate) active_definitions_version: Option<u64>,
    pub(crate) ddl_hash: String,
}

/// Pending cache update captured inside a commit transaction before commit.
pub(crate) struct PendingCommitCache {
    pub(crate) ledger_seq: u64,
    pub(crate) export_prev_hash: String,
    pub(crate) store_format: String,
    pub(crate) bindings: std::collections::BTreeMap<String, String>,
    pub(crate) active_definitions_version: Option<u64>,
    pub(crate) ddl_hash: String,
}

impl CommitStateCache {
    pub(crate) fn scope_checked(&self, scope: &str) -> bool {
        scope.is_ascii()
            && self
                .bindings
                .get("scope")
                .is_none_or(|bound| bound == scope)
    }

    pub(crate) fn next_ledger_seq(receipt: &super::Receipt) -> u64 {
        if receipt.body.event_count == 0 {
            receipt.body.first_event_seq.saturating_sub(1)
        } else {
            receipt
                .body
                .first_event_seq
                .saturating_add(receipt.body.event_count)
                .saturating_sub(1)
        }
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn snapshot_commit_cache(
        &self,
        eligible: bool,
    ) -> Result<Option<CommitStateCache>, CellError> {
        if !eligible || self.scrub.borrow().is_fenced() {
            return Ok(None);
        }
        let Some(rev) = self.conn.read_cache_revision()? else {
            return Ok(None);
        };
        Ok(self
            .commit_cache
            .borrow()
            .as_ref()
            .filter(|c| c.revision == rev && c.ddl_hash == self.model.ddl_hash())
            .cloned())
    }

    pub(crate) fn update_commit_cache(
        &self,
        pending: Option<PendingCommitCache>,
        receipt: &super::Receipt,
    ) {
        if let Some(next) = pending
            && !self.scrub.borrow().is_fenced()
            && let Ok(Some(revision)) = self.conn.read_cache_revision()
        {
            self.commit_cache.replace(Some(CommitStateCache {
                revision,
                commit_seq: receipt.body.commit_seq,
                ledger_seq: next.ledger_seq,
                ledger_hash: receipt.body.ledger_head.clone(),
                clock_floor: receipt.body.logical_time,
                export_prev_hash: next.export_prev_hash,
                store_format: next.store_format,
                bindings: next.bindings,
                active_definitions_version: next.active_definitions_version,
                ddl_hash: next.ddl_hash,
            }));
        } else {
            self.commit_cache.borrow_mut().take();
        }
    }
}

/// Build the commit's [`super::ReceiptBody`] from its committed batch,
/// written rows, linked rows, ledger span, and quantity results.
#[allow(
    clippy::too_many_arguments,
    reason = "assembles ReceiptBody from the commit transaction's outputs"
)]
pub(crate) fn build_receipt_body(
    commit_seq: u64,
    definitions_version: u64,
    batch: &CommitBatch,
    request_hash: String,
    quantity_result: Option<super::QuantityBatch<norn_kernel::quantity::QuantityResult>>,
    written: Vec<super::WrittenRow>,
    linked: Vec<super::LinkedRow>,
    first_event_seq: u64,
    ledger_head: String,
    fork_pin: Option<crate::fork::ForkPin>,
    atomic_through: super::AtomicBackfillSpan,
) -> Result<super::ReceiptBody, CellError> {
    let mut body = super::ReceiptBody {
        commit_seq,
        definitions_version,
        world: batch.world.clone(),
        logical_time: batch.logical_time,
        idempotency_key: batch.idempotency_key.clone(),
        request_hash,
        quantity: super::ReceiptQuantityRequests::from_option(batch.quantity.clone()),
        quantity_result: super::ReceiptQuantityResults::from_option(quantity_result),
        quantity_intent: batch.quantity_intent.clone(),
        consumed: batch.consumes.clone(),
        written,
        linked,
        first_event_seq,
        event_count: u64::try_from(batch.events.len())
            .map_err(|_overflow| CellError::OutOfRange("event count"))?,
        ledger_head,
        enqueued: batch
            .effects
            .iter()
            .filter_map(|effect| match effect {
                EffectRow::Enqueue { command } => Some(command.command_id.clone()),
                EffectRow::ClaimPerform { .. }
                | EffectRow::ReconcileOutbox { .. }
                | EffectRow::RecordCompensation { .. }
                | EffectRow::RecordLateOutcome { .. }
                | EffectRow::Schedule { .. }
                | EffectRow::CancelTimer { .. } => None,
            })
            .collect(),
        scheduled: batch
            .effects
            .iter()
            .filter_map(|effect| match effect {
                EffectRow::Schedule { timer } => Some(timer.timer_id.clone()),
                EffectRow::Enqueue { .. }
                | EffectRow::ClaimPerform { .. }
                | EffectRow::ReconcileOutbox { .. }
                | EffectRow::RecordCompensation { .. }
                | EffectRow::RecordLateOutcome { .. }
                | EffectRow::CancelTimer { .. } => None,
            })
            .collect(),
        fork_pin,
        atomic_through,
    };
    if let (Some(requests), Some(results)) = (body.quantity.as_ref(), body.quantity_result.as_ref())
    {
        for (request, result) in requests.iter().zip(results.iter()) {
            if let Some((id, reservation)) = &result.reservation
                && reservation.status.is_open()
            {
                body.scheduled.push(crate::quantity::expiry_timer_id(
                    &batch.world,
                    &request.ledger_id,
                    id,
                )?);
            }
        }
    }
    Ok(body)
}

/// Reconcile a commit batch's logical time and quantity fields without cloning
/// when no mutation is required.
#[allow(
    clippy::too_many_arguments,
    reason = "in-transaction batch reconciliation shares the commit's origin and prior receipt"
)]
pub(crate) fn reconcile_commit_batch<'a, E: SqlEngine>(
    conn: &E,
    effective_batch: &'a CommitBatch,
    origin: CommitOrigin<'_>,
    prior_receipt: Option<&super::Receipt>,
    floor: u64,
    submitted: Option<&Value>,
    version: u64,
) -> Result<(std::borrow::Cow<'a, CommitBatch>, Option<Value>, bool), CellError> {
    let mut reconciled = std::borrow::Cow::Borrowed(effective_batch);
    if let Some(prior) = prior_receipt
        && matches!(
            origin,
            CommitOrigin::System(SystemReplayPolicy::InheritPriorTime)
        )
        && reconciled.logical_time != prior.body.logical_time
    {
        reconciled.to_mut().logical_time = prior.body.logical_time;
    }
    if matches!(origin, CommitOrigin::Host { .. })
        && prior_receipt.is_none()
        && reconciled.logical_time < floor
        && crate::function_receipt::follows_floor(conn, &reconciled)?
    {
        reconciled.to_mut().logical_time = floor;
    }
    if matches!(
        origin,
        CommitOrigin::Host {
            auto_fence: true,
            ..
        }
    ) && reconciled.quantity.is_some()
    {
        let world = reconciled.world.clone();
        if let Some(requests) = reconciled.to_mut().quantity.as_mut() {
            if let Some(prior) = prior_receipt {
                if let Some(prior_requests) = prior.body.quantity.as_ref()
                    && requests.0.len() == prior_requests.0.len()
                    && requests.0.iter().zip(&prior_requests.0).all(|(req, prev)| {
                        req.version == prev.version
                            && req.ledger_id == prev.ledger_id
                            && req.operation == prev.operation
                    })
                {
                    for (req, prev) in requests.0.iter_mut().zip(&prior_requests.0) {
                        req.balance_versions.clone_from(&prev.balance_versions);
                    }
                }
            } else {
                for request in &mut requests.0 {
                    request.balance_versions =
                        crate::quantity::balance_versions(conn, &world, request)?;
                }
            }
        }
    }
    if let Some(prior) = prior_receipt
        && prior.body.quantity.is_some() != reconciled.quantity.is_some()
    {
        return Err(CellError::IdempotencyConflict(
            reconciled.idempotency_key.clone().unwrap_or_default(),
        ));
    }
    if let Some(prior) = prior_receipt
        && reconciled.quantity.is_some()
    {
        reconciled.to_mut().logical_time = prior.body.logical_time;
        if let Some(request) = &reconciled.quantity {
            for request in request.iter() {
                crate::quantity::check_request(conn, &reconciled, request)?;
            }
        }
    }
    let quantity_input = if reconciled.quantity.is_some() {
        Some(match submitted {
            Some(input) => input.clone(),
            None => crate::quantity::retry_input(effective_batch)?,
        })
    } else {
        None
    };
    if let Some(input) = &quantity_input {
        let pinned_version = prior_receipt.map_or(version, |prior| prior.body.definitions_version);
        reconciled.to_mut().quantity_intent = super::QuantityIntentPin::Pinned(
            crate::quantity::retry_identity(input, pinned_version)?,
        );
    }
    let mut replay_quantity = false;
    if let Some(prior) = prior_receipt
        && reconciled.quantity.is_some()
    {
        reconciled.to_mut().logical_time = prior.body.logical_time;
        if reconciled.quantity_intent != prior.body.quantity_intent
            || reconciled.quantity != prior.body.quantity
        {
            return Err(CellError::IdempotencyConflict(
                reconciled.idempotency_key.clone().unwrap_or_default(),
            ));
        }
        let request = reconciled.quantity.as_ref().ok_or(CellError::Quantity(
            norn_kernel::quantity::QuantityError::Corrupt,
        ))?;
        crate::quantity::verify_replay(conn, &reconciled, request)?;
        replay_quantity = true;
    }
    Ok((reconciled, quantity_input, replay_quantity))
}

/// How [`SystemWrite`] handles an existing receipt with the same idempotency
/// key inside the single commit transaction, eliminating duplicate outer reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SystemReplayPolicy {
    Strict,
    ReplayExistingKey,
    InheritPriorTime,
}

impl SystemWrite {
    const fn replay_policy(&self) -> SystemReplayPolicy {
        match self {
            Self::HostEvents { .. } => SystemReplayPolicy::ReplayExistingKey,
            Self::Privacy { .. } => SystemReplayPolicy::InheritPriorTime,
            Self::Quantity { .. }
            | Self::ClaimPerform { .. }
            | Self::ReconcileOutbox { .. }
            | Self::RecordCompensation { .. }
            | Self::RecordLateOutcome { .. }
            | Self::Provision { .. }
            | Self::DatasetManifest { .. }
            | Self::RestatementSlot { .. } => SystemReplayPolicy::Strict,
        }
    }
}

impl<E: SqlEngine> HostStore<E> {
    /// Commit one [`SystemWrite`] at `at`, atomically.
    ///
    /// # Errors
    ///
    /// Any [`CellError`]; on error nothing was written.
    pub(crate) fn apply_system(
        &mut self,
        at: &At<'_>,
        write: SystemWrite,
    ) -> Result<CommitOutcome, CellError> {
        self.apply_system_guarded(at, write, |_reader| Ok(()), &mut |_point| Ok(()))
    }

    /// [`Self::apply_system`] after `guard` admits it inside the same
    /// transaction, with a fault probe at every [`CommitPoint`].
    ///
    /// # Errors
    ///
    /// The guard's refusal, or any [`CellError`]; on error nothing was written.
    pub(crate) fn apply_system_guarded(
        &mut self,
        at: &At<'_>,
        write: SystemWrite,
        guard: impl FnOnce(&HostReader<'_, E>) -> Result<(), CellError>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<CommitOutcome, CellError> {
        let policy = write.replay_policy();
        let batch = write.batch(at)?;
        match self.commit_guarded_inner(
            &batch,
            None,
            None,
            CommitOrigin::System(policy),
            |reader| guard(reader).map(|()| ((), None)),
            probe,
        ) {
            Ok(((), outcome)) => Ok(outcome),
            Err(GuardedError::Guard(error) | GuardedError::Store(error)) => Err(error),
        }
    }
}
