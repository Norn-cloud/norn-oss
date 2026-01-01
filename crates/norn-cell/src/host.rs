//! The [`CellHost`] driver over the normalized SQLite store
//! (T4-CELL-2, #2676).
//!
//! [`SqliteCell`] implements the kernel's four-verb trait over one
//! [`CellStore`]:
//!
//! - **commit** runs the kernel's own admission check ([`Proposed`] →
//!   [`Checked`], [`norn_kernel::check_commit`]) *inside* the store's commit transaction
//!   (`CellStore::commit_guarded_submitted`, which demands the check's
//!   [`norn_kernel::CommitSeal`]), then writes the consumed delivery, the
//!   whole-object writes, the ledger events, and the command/timer enqueues
//!   in that one SQLite transaction: commit and enqueue are atomic, and a
//!   refused commit writes nothing.
//! - **perform** durably claims the outbox head before executing it through
//!   the driver's responder (the simulated outside world), then records its
//!   result before returning it. A recorded result is redelivered without
//!   another execution; a claim left without a result is surfaced for
//!   external reconciliation. The result remains pending until a commit
//!   consumes it.
//! - **observe** and **clock** peek the inbox and the timer table; nothing is
//!   removed until a commit consumes it.
//!
//! Time is the driver's logical clock ([`SqliteCell::advance_to`]); external
//! observations arrive through [`SqliteCell::inject`]. The default engine is
//! the native SQLite test driver; portable hosts supply their own engine.

mod claim;

use std::collections::BTreeMap;
use std::marker::PhantomData;
#[cfg(feature = "native")]
use std::path::Path;

use norn_ir::RuntimeValue as Value;
use norn_kernel::cell_host::{JsonObject, ObjectTypeName};
use norn_kernel::{
    BoundedFact, CellCommit, CellHost, Checked, Command, CommandId, CommitError, CommitModel,
    CommitReceipt, CommitVersions, CommitView, Consumed, DueTimer, Effect, FactKey, FactMutation,
    FactState, FactVersion, Generation, LedgerSeq, LinkKey, LinkMutation, LinkReadTarget,
    LinkState, LogicalTime, ObservationAuthorization, ObservationEvent, ObservationId, Observed,
    OwnedRowsCommitProof, Performed, PredicateActionRead, PredicateObject, PredicateQuery,
    PredicateReadMember, Proposed, TimerId, WrittenLinkVersion, WrittenVersion,
    check_commit_identifiers,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(feature = "native")]
use crate::engine::NativeEngine;
use crate::engine::{DefaultEngine, SqlEngine};
use crate::error::CellError;
use crate::model::Model;
use crate::predicate_scan::{self, predicate_objects};
use crate::reactive::{BudgetedRead, DecodeBudget, ReactiveLimits};
use crate::read::{PendingTimer, StoreReader};
use crate::store::At;
#[cfg(feature = "native")]
use crate::store::StoreOptions;
use crate::store::{
    CellStore, CommitBatch, CommitOutcome, Consumption, EffectRow, FactWriteRow, GuardedError,
    InstalledDefinitionInput, InstalledDefinitionSet, LinkChange, MAIN_WORLD,
    MarkingDeclassification, MarkingReveal, OutboxCommand, SystemWrite, TimerEntry,
};

/// Where a system write of a host bound to `scope` lands.
const fn at<'a>(scope: &'a str, world: &'a str, logical_time: u64) -> At<'a> {
    At {
        world,
        scope,
        logical_time,
    }
}

/// PARKED-1 (P3): how a commit consuming a parked command's result settles it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Settlement<I> {
    /// The result is already durable (an engine before P3 recorded it apart);
    /// consume only.
    #[default]
    Recorded,
    /// Record this result and consume it in the same transaction. Refused
    /// with `NotPending` when the command is not parked and pending at that
    /// generation, or already has a result: a parked command completes once.
    Record(I),
}

/// Explicit per-commit admission options beyond the kernel [`CellCommit`].
#[derive(Default)]
pub(crate) struct CommitOptions<'a> {
    pub(crate) authorization: Option<&'a ObservationAuthorization>,
    pub(crate) owned_rows: Option<OwnedRowsCommitProof>,
    pub(crate) quantity: Option<(&'a [norn_ir::quantity_ledger::QuantityRequest], &'a str)>,
    pub(crate) derived: &'a [(FactKey, Vec<String>)],
    pub(crate) references: &'a [norn_kernel::FactExpectation],
    pub(crate) property_reads: &'a [(norn_kernel::FactExpectation, Vec<String>)],
    pub(crate) mapped: &'a [crate::mapping_bundle::MappingBundle],
    pub(crate) bookkeeping: Option<norn_ir::RuntimeValue>,
    pub(crate) mode: crate::function_receipt::ReceiptCommitMode,
    pub(crate) stamp: Option<norn_kernel::CreatorStampProof>,
    pub(crate) settling: Option<crate::store::ParkedSettlement>,
    pub(crate) source_fence: crate::source_cursor::SourceReportFence<'a>,
}

/// The simulated outside world: maps a performed command to the kernel input
/// its result becomes. `Send`, so a driver can be shared behind a mutex by a
/// server host.
pub type Responder<C, I> = Box<dyn FnMut(&Command<C>) -> I + Send>;

pub use claim::ClaimOutcome;

/// A `CellHost` over a [`CellStore`], using its selected SQL engine.
pub struct SqliteCell<E, C, I, S: SqlEngine = DefaultEngine> {
    pub(crate) store: CellStore<S>,
    pub(crate) scope: String,
    now: LogicalTime,
    responder: Responder<C, I>,
    published: Vec<CommitReceipt>,
    /// S6c, S5a: the bookkeeping events the next commit carries, set only
    /// for the span of [`Self::attributed`].
    attached: Vec<norn_ir::RuntimeValue>,
    /// RECEIPT-CONSUME-1: the host's Function receipt authority state.
    pub(crate) receipts: crate::function_receipt::ReceiptHost,
    events: PhantomData<fn() -> E>,
}

impl<E, C, I, S> std::fmt::Debug for SqliteCell<E, C, I, S>
where
    S: SqlEngine + std::fmt::Debug,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteCell")
            .field("store", &self.store)
            .field("scope", &self.scope)
            .field("now", &self.now)
            .field("published", &self.published.len())
            .finish_non_exhaustive()
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S> {
    /// A driver over `store`, recording created objects under tenant
    /// `scope`, at the epoch, whose outside world is `responder`. The store
    /// is bound to `scope` ([`CellStore::bind`]), so a file is never served
    /// under another tenant scope.
    ///
    /// # Errors
    ///
    /// [`CellError::BindingMismatch`] for a file of another scope.
    pub fn new(
        mut store: CellStore<S>,
        scope: impl Into<String>,
        responder: impl FnMut(&Command<C>) -> I + Send + 'static,
    ) -> Result<Self, CellError> {
        let scope = scope.into();
        store.bind("scope", &scope)?;
        let now = LogicalTime::from_millis(store.read().clock_floor()?);
        Ok(Self {
            store,
            scope,
            now,
            responder: Box::new(responder),
            published: Vec::new(),
            attached: Vec::new(),
            receipts: crate::function_receipt::ReceiptHost::default(),
            events: PhantomData,
        })
    }

    /// The underlying store.
    #[must_use]
    pub const fn store(&self) -> &CellStore<S> {
        &self.store
    }

    /// Give the store back, for a host that runs this cell's event profile
    /// on a store it then serves through another (for example, mapping
    /// recorded observations before serving actions).
    #[must_use]
    pub fn into_store(self) -> CellStore<S> {
        self.store
    }

    /// This cell, its store, clock and outside world unchanged, under another
    /// ledger event profile: a host that serves actions maps captured source
    /// rows under the observation profile on the same store, then turns back.
    #[must_use]
    pub fn into_profile<E2>(self) -> SqliteCell<E2, C, I, S> {
        SqliteCell {
            store: self.store,
            scope: self.scope,
            now: self.now,
            responder: self.responder,
            published: self.published,
            attached: self.attached,
            receipts: self.receipts,
            events: PhantomData,
        }
    }

    /// The store, for in-crate captures the cell makes itself
    /// (MAP-REPROCESS-1).
    pub(crate) const fn store_mut(&mut self) -> &mut CellStore<S> {
        &mut self.store
    }

    /// FORK-LIFE-1: durable lifecycle state of this cell's fork (`None` on `main`).
    ///
    /// # Errors
    /// Store read or fork-state decoding errors.
    pub fn fork_state(&self) -> Result<Option<crate::fork::ForkState>, CellError> {
        self.store.fork_state()
    }

    /// FORK-LIFE-1: close an open fork as `discarded`.
    ///
    /// # Errors
    /// As [`CellStore::discard_fork`].
    pub fn discard_fork(&mut self) -> Result<(), CellError> {
        self.store.discard_fork()
    }

    /// FORK-LIFE-1: close an open fork as `expired`.
    ///
    /// # Errors
    /// As [`CellStore::expire_fork`].
    pub fn expire_fork(&mut self) -> Result<(), CellError> {
        self.store.expire_fork()
    }

    /// Capture pinned mapping evidence while the cell owns its store.
    ///
    /// # Errors
    /// Invalid framing/pins or the existing atomic inbox capture failure.
    pub fn inject_mapping_bundle(
        &mut self,
        raw: &Observed<Value>,
        input: &crate::mapping_bundle::MappingInput,
    ) -> Result<(String, bool), CellError> {
        self.store.inject_mapping_bundle(raw, input)
    }

    /// Capture a page of raw source records read from one dataset
    /// (OBS-PAGE-1); see [`CellStore::inject_mapping_page`].
    ///
    /// # Errors
    /// Framing refusals, invalid pins, or the durable inbox failure.
    pub fn inject_mapping_page(
        &mut self,
        raws: &[Observed<Value>],
        input: &crate::mapping_bundle::MappingInput,
    ) -> Result<crate::mapping_page::CapturedPage, CellError> {
        self.store.inject_mapping_page(raws, input)
    }

    /// Begin a private rebuild in this native host's world and tenant scope.
    /// # Errors
    /// Refuses foreign scope, stale slot versions or invalid rebuild declarations.
    pub fn begin_restatement(
        &mut self,
        id: &str,
        context: crate::compute::QueryContext,
        expected_version: u64,
        reason: &str,
        slices: &std::collections::BTreeSet<String>,
    ) -> Result<crate::compute::restatement::RestatementBuild, CellError> {
        if context.world != MAIN_WORLD || context.scope != self.scope {
            return Err(CellError::ComputeRefused("core.compute.stale_input"));
        }
        self.store
            .begin_restatement(id, context, expected_version, reason, slices)
    }

    /// Stage a complete candidate; declared native actions still own approval/activation.
    /// # Errors
    /// Foreign host/scope, a stale rebuild token or transactional failure.
    pub fn stage_restatement(
        &mut self,
        prepared: crate::compute::restatement::PreparedRestatement,
    ) -> Result<(), CellError> {
        if !prepared.matches_context(MAIN_WORLD, &self.scope) {
            return Err(CellError::ComputeRefused("core.compute.stale_input"));
        }
        self.store.stage_restatement(prepared)
    }

    /// Atomically append host-owned events under a durable idempotency key.
    ///
    /// This boundary intentionally accepts events only: it cannot write
    /// business facts, consume deliveries, or enqueue effects. It is for
    /// projections that publish deterministic host findings to the ledger.
    ///
    /// # Errors
    ///
    /// Serialization or store errors.
    pub fn commit_host_events_idempotently(
        &mut self,
        idempotency_key: &str,
        events: Vec<E>,
    ) -> Result<(), CellError>
    where
        E: Serialize,
    {
        if self
            .store
            .read()
            .receipt_by_idempotency_key(MAIN_WORLD, idempotency_key)?
            .is_some()
        {
            return Ok(());
        }
        let events = events
            .into_iter()
            .map(|event| to_runtime(&event))
            .collect::<Result<Vec<_>, _>>()?;
        let write = SystemWrite::HostEvents {
            idempotency_key: idempotency_key.to_owned(),
            events,
        };
        self.store
            .apply_system(&at(&self.scope, MAIN_WORLD, self.now.as_millis()), write)?;
        Ok(())
    }

    /// Atomically remove selected current markings from one exact fact
    /// version and append its authorization receipt to the ledger.
    ///
    /// The caller must authorize the trusted actor while holding exclusive
    /// access to this cell. The store rechecks the object version, current
    /// markings, event payload, and idempotency hash inside the same SQL
    /// transaction before applying the visibility change.
    ///
    /// # Errors
    ///
    /// A version conflict, invalid declassification, serialization, or
    /// storage failure.
    pub fn declassify_markings(
        &mut self,
        idempotency_key: &str,
        change: MarkingDeclassification,
    ) -> Result<CommitOutcome, CellError> {
        // Keep retries identical after the host clock advances. The store
        // still compares the complete request hash, so reusing a key with a
        // different change remains a conflict.
        let logical_time = self
            .store
            .read()
            .receipt_by_idempotency_key(MAIN_WORLD, idempotency_key)?
            .map_or(self.now.as_millis(), |receipt| receipt.body.logical_time);
        let write = SystemWrite::Privacy {
            idempotency_key: idempotency_key.to_owned(),
            event: change.ledger_event()?,
            declassification: Some(Box::new(change)),
        };
        self.store
            .apply_system(&at(&self.scope, MAIN_WORLD, logical_time), write)
    }

    /// Append the receipt of one reveal to the ledger, at this host's clock.
    /// An exact retry under the same key replays the first receipt; a key
    /// reused for another reveal is a conflict.
    ///
    /// # Errors
    /// An idempotency conflict, serialization or storage failure.
    pub fn record_reveal(
        &mut self,
        idempotency_key: &str,
        reveal: &MarkingReveal,
    ) -> Result<CommitOutcome, CellError> {
        self.record_privacy_event(idempotency_key, reveal.ledger_event()?)
    }

    /// Append one privacy receipt event (a reveal, a guarded model call) to
    /// the ledger at this host's clock, under a durable idempotency key. The
    /// boundary takes one event only: it writes no fact and enqueues nothing.
    ///
    /// # Errors
    /// An idempotency conflict, serialization or storage failure.
    pub fn record_privacy_event(
        &mut self,
        idempotency_key: &str,
        event: Value,
    ) -> Result<CommitOutcome, CellError> {
        let logical_time = self
            .store
            .read()
            .receipt_by_idempotency_key(MAIN_WORLD, idempotency_key)?
            .map_or(self.now.as_millis(), |receipt| receipt.body.logical_time);
        let write = SystemWrite::Privacy {
            idempotency_key: idempotency_key.to_owned(),
            event,
            declassification: None,
        };
        self.store
            .apply_system(&at(&self.scope, MAIN_WORLD, logical_time), write)
    }

    /// MANIFEST-COMMIT-1: commit `manifest` as the current dataset of its
    /// type in the main world, at this host's clock and bound scope, and
    /// return its identity and receipt (MANIFEST-04 binds `request`).
    ///
    /// # Errors
    /// As [`CellStore::commit_dataset_manifest`].
    pub fn commit_dataset_manifest(
        &mut self,
        manifest: &crate::dataset_manifest::DatasetManifest,
        request: Option<&crate::dataset_manifest::DatasetRequest>,
    ) -> Result<(String, crate::Receipt), CellError> {
        let logical_time = self.now.as_millis();
        self.store
            .commit_dataset_manifest(MAIN_WORLD, &self.scope, logical_time, manifest, request)
    }

    /// Commit one complete quantity operation using this host's injected clock
    /// and bound scope. Exact retries retain the original trusted timestamp.
    ///
    /// # Errors
    /// Typed quantity refusals, changed-input reuse, or storage errors.
    pub fn commit_quantity(
        &mut self,
        request: &norn_ir::quantity_ledger::QuantityRequest,
        idempotency_key: &str,
    ) -> Result<crate::store::CommitOutcome, CellError> {
        if idempotency_key.is_empty() || idempotency_key.len() > 128 {
            return Err(norn_kernel::quantity::QuantityError::InvalidContract.into());
        }
        let previous = self
            .store
            .read()
            .receipt_by_idempotency_key(MAIN_WORLD, idempotency_key)?;
        let logical_time =
            previous.map_or(self.now.as_millis(), |receipt| receipt.body.logical_time);
        let write = SystemWrite::Quantity {
            idempotency_key: idempotency_key.to_owned(),
            request: Box::new(request.clone()),
            timer: None,
        };
        self.store
            .apply_system(&at(&self.scope, MAIN_WORLD, logical_time), write)
    }

    /// Submit one due quantity Expire through the ordinary atomic commit path.
    /// The host runtime calls this after injecting its Clock; the kernel never
    /// creates timers. Timer consumption and hold release share the receipt.
    ///
    /// # Errors
    /// Corrupt timer/reservation correspondence or normal commit refusals.
    pub fn expire_quantity_due(&mut self) -> Result<bool, CellError> {
        let Some(pending) = self.store.read().due_quantity_timer(self.now.as_millis())? else {
            return Ok(false);
        };
        self.expire_quantity(&pending)?;
        Ok(true)
    }

    /// TIMER-RETRY-1: submit the quantity Expire of exactly `pending` (a
    /// due quantity timer the host selected) through the ordinary atomic
    /// commit path, consuming that timer incarnation with the release. One
    /// reservation that cannot expire never blocks another's expiry.
    ///
    /// # Errors
    /// Corrupt timer/reservation correspondence or normal commit refusals;
    /// nothing is committed.
    pub fn expire_quantity(
        &mut self,
        pending: &crate::read::PendingTimer,
    ) -> Result<(), CellError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Deadline {
            world: String,
            ledger: String,
            reservation: String,
            due: u64,
        }
        let deadline: Deadline = from_runtime(&pending.timer.timer)?;
        let id = crate::quantity::expiry_timer_id(
            &deadline.world,
            &deadline.ledger,
            &deadline.reservation,
        )?;
        let reservation = self
            .store
            .read()
            .quantity_reservation(&deadline.world, &deadline.ledger, &deadline.reservation)?
            .ok_or(norn_kernel::quantity::QuantityError::Corrupt)?;
        if id != pending.timer.timer_id
            || deadline.due != pending.timer.due
            || reservation.expires_at != deadline.due
            || !reservation.status.is_open()
        {
            return Err(norn_kernel::quantity::QuantityError::Corrupt.into());
        }
        let mut request = norn_ir::quantity_ledger::QuantityRequest {
            version: norn_ir::quantity_ledger::QUANTITY_CELL_VERSION.into(),
            ledger_id: deadline.ledger,
            balance_versions: Vec::new(),
            operation: norn_ir::quantity_ledger::QuantityOperation::Expire {
                reservation_id: deadline.reservation,
            },
        };
        request.balance_versions = self
            .store
            .read()
            .quantity_balance_versions(&deadline.world, &request)?;
        let write = SystemWrite::Quantity {
            idempotency_key: format!("{}:{}", id, pending.commit_seq),
            request: Box::new(request),
            timer: Some((id, pending.commit_seq)),
        };
        let place = at(&self.scope, &deadline.world, self.now.as_millis());
        self.store.apply_system(&place, write)?;
        Ok(())
    }

    /// The driver's current logical time.
    #[must_use]
    pub const fn now(&self) -> LogicalTime {
        self.now
    }

    /// Moves the clock forward to `now` (never backwards).
    pub fn advance_to(&mut self, now: LogicalTime) {
        self.now = self.now.max(now);
    }

    /// How many times the outside world executed a command.
    ///
    /// # Errors
    ///
    /// Engine errors.
    pub fn executions(&self) -> Result<u64, CellError> {
        self.store.read().executions()
    }

    /// Every receipt passed to [`CellHost::publish`], in order.
    #[must_use]
    pub fn published(&self) -> &[CommitReceipt] {
        &self.published
    }

    /// Install a checker-admitted definition set into this cell. The store
    /// commits the projected model, retained set, active version, and ledger
    /// event atomically before the in-memory model is replaced.
    ///
    /// # Errors
    ///
    /// A version conflict, unsafe model migration, or store error.
    pub fn install_definitions(
        &mut self,
        candidate_model: Model,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        let installed = self.store.install_definitions(
            candidate_model,
            input,
            expected_version,
            &self.scope,
        )?;
        self.advance_to(LogicalTime::from_millis(installed.installed_at));
        Ok(installed)
    }

    /// Install one retained (non-kernel) definition revision through the
    /// governed definitions install; see [`CellStore::install_retained_definition`].
    ///
    /// # Errors
    ///
    /// A definitions-version or retained-revision conflict, or a store error.
    pub fn install_retained_definition(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        change: &crate::retained::RetainedDefinitionChange,
    ) -> Result<InstalledDefinitionSet, CellError> {
        let installed = self.store.install_retained_definition(
            candidate_model,
            input,
            expected_version,
            &self.scope,
            change,
        )?;
        self.advance_to(LogicalTime::from_millis(installed.installed_at));
        Ok(installed)
    }

    /// Install a checker-admitted definition set with retained revisions
    /// riding it, in one transaction; see
    /// [`CellStore::install_definitions_riding`].
    ///
    /// # Errors
    ///
    /// A definitions-version or retained-revision conflict, unsafe model
    /// migration, or store error; any of them installs nothing.
    pub fn install_definitions_riding(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        riding: &[crate::retained::RetainedDefinitionChange],
    ) -> Result<InstalledDefinitionSet, CellError> {
        let installed = self.store.install_definitions_riding(
            candidate_model,
            input,
            expected_version,
            &self.scope,
            riding,
        )?;
        self.advance_to(LogicalTime::from_millis(installed.installed_at));
        Ok(installed)
    }

    /// Check the same version-bound definition candidate against this cell's
    /// live values and return the installation preview without modifying it.
    ///
    /// # Errors
    /// A version conflict, unsafe model migration, or store error.
    pub fn check_definitions(
        &self,
        candidate_model: &Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.store
            .check_definitions_in_scope(candidate_model, input, expected_version, &self.scope)
    }
}

#[cfg(feature = "native")]
impl<E, C, I> SqliteCell<E, C, I, NativeEngine> {
    /// A driver over the store file at `path` (see [`CellStore::open`]).
    ///
    /// # Errors
    ///
    /// As [`CellStore::open`].
    pub fn open(
        path: &Path,
        model: Model,
        options: StoreOptions,
        scope: impl Into<String>,
        responder: impl FnMut(&Command<C>) -> I + Send + 'static,
    ) -> Result<Self, CellError> {
        Self::new(CellStore::open(path, model, options)?, scope, responder)
    }

    /// A driver over an in-memory store.
    ///
    /// # Errors
    ///
    /// As [`CellStore::open_in_memory`].
    pub fn open_in_memory(
        model: Model,
        scope: impl Into<String>,
        responder: impl FnMut(&Command<C>) -> I + Send + 'static,
    ) -> Result<Self, CellError> {
        Self::new(CellStore::open_in_memory(model)?, scope, responder)
    }
}

impl<E, C, I: Serialize, S: SqlEngine> SqliteCell<E, C, I, S> {
    /// Ingests one external observation; an id ingested before (pending or
    /// consumed) is ignored. Returns whether it was accepted.
    ///
    /// # Errors
    ///
    /// Serialization or engine errors.
    pub fn inject(&mut self, observed: &Observed<I>) -> Result<bool, CellError> {
        self.store.inject(&observed.id.0, &to_runtime(observed)?)
    }
}

/// The store's consumption reference for a kernel one.
fn consumption(consumed: &Consumed) -> Consumption {
    match consumed {
        Consumed::Timer { id, incarnation } => Consumption::Timer {
            timer_id: id.0.clone(),
            incarnation: incarnation.0,
        },
        Consumed::Result {
            command,
            generation,
        } => Consumption::Result {
            command_id: command.0.clone(),
            generation: generation.0,
        },
        Consumed::Observation { id } => Consumption::Observation {
            observation_id: id.0.clone(),
        },
    }
}

/// The kernel's consumption reference for a store one.
fn consumed(consumption: &Consumption) -> Consumed {
    match consumption {
        Consumption::Timer {
            timer_id,
            incarnation,
        } => Consumed::Timer {
            id: TimerId(timer_id.clone()),
            incarnation: LedgerSeq(*incarnation),
        },
        Consumption::Result {
            command_id,
            generation,
        } => Consumed::Result {
            command: CommandId(command_id.clone()),
            generation: Generation(*generation),
        },
        Consumption::Observation { observation_id } => Consumed::Observation {
            id: ObservationId(observation_id.clone()),
        },
    }
}

/// One committed ledger entry as the kernel sees it: the commit's position,
/// the delivery it consumed, the objects it wrote, and its events.
#[derive(Debug, Clone, PartialEq)]
pub struct CommitRecord<E> {
    /// The commit's ledger position.
    pub seq: LedgerSeq,
    /// The delivery it consumed.
    pub consumed: Option<Consumed>,
    /// The objects it wrote and their new versions.
    pub written: Vec<WrittenVersion>,
    /// The links it wrote and their new versions.
    pub linked: Vec<WrittenLinkVersion>,
    /// Its events, in order.
    pub events: Vec<E>,
}

/// Typed data as an exact runtime value (#2770: through exact JSON text,
/// never `serde_json`'s binary numbers).
pub(crate) fn to_runtime<T: Serialize + ?Sized>(value: &T) -> Result<Value, CellError> {
    norn_ir::runtime::encode(value).map_err(CellError::Encoding)
}

/// Typed data decoded from an exact runtime value.
fn from_runtime<T: DeserializeOwned>(value: &Value) -> Result<T, CellError> {
    norn_ir::runtime::decode(value).map_err(CellError::Encoding)
}

/// The version of `key` as the kernel sees it.
pub(crate) fn version_of<S: SqlEngine>(
    reader: &StoreReader<'_, S>,
    key: &FactKey,
) -> Result<FactVersion, CellError> {
    reader
        .version(MAIN_WORLD, key.object_type.as_str(), &key.key)
        .map(FactVersion)
}

/// The committed state of link `key` as the kernel sees it.
pub(crate) fn link_state<S: SqlEngine>(
    reader: &StoreReader<'_, S>,
    key: &LinkKey,
) -> Result<LinkState, CellError> {
    crate::link_guard::link_state(reader, key)
}

/// What the kernel's admission check reads, inside the commit transaction.
pub(crate) struct GuardView<'r, 'c, S: SqlEngine>(pub(crate) &'r StoreReader<'c, S>);

impl<S: SqlEngine> CommitView for GuardView<'_, '_, S> {
    type Error = CellError;

    fn pending(&self, consumed: &Consumed) -> Result<bool, CellError> {
        self.0.is_pending(&consumption(consumed))
    }

    fn version(&self, key: &FactKey) -> Result<FactVersion, CellError> {
        version_of(self.0, key)
    }

    fn concrete(&self, key: &FactKey) -> Result<Option<ObjectTypeName>, CellError> {
        Ok(self
            .0
            .root_row(MAIN_WORLD, key.object_type.as_str(), &key.key)?
            .map(|(concrete, _, _)| ObjectTypeName(concrete)))
    }

    fn can_read_observed_source_owners(&self) -> bool {
        true
    }

    fn observed_source_owner(
        &self,
        marker: &FactKey,
    ) -> Result<Option<norn_kernel::snapshot_observe::ObservedSourceOwner>, CellError> {
        self.0
            .object(MAIN_WORLD, marker.object_type.as_str(), &marker.key)?
            .and_then(|record| record.values.get("owner").cloned())
            .filter(|owner| !owner.is_null())
            .map(|owner| norn_ir::runtime::decode(&owner).map_err(CellError::Encoding))
            .transpose()
    }

    fn link_version(&self, key: &LinkKey) -> Result<FactVersion, CellError> {
        // The key is canonical (hierarchy roots); the version is too.
        self.0
            .link_version(
                MAIN_WORLD,
                key.source.object_type.as_str(),
                &key.link,
                &key.source.key,
                key.target.object_type.as_str(),
                &key.target.key,
            )
            .map(FactVersion)
    }

    fn object_values(&self, key: &FactKey) -> Result<Option<norn_ir::RuntimeObject>, CellError> {
        Ok(self
            .0
            .object(MAIN_WORLD, key.object_type.as_str(), &key.key)?
            .map(|record| record.values))
    }

    fn links_of(&self, key: &FactKey) -> Result<Vec<LinkKey>, CellError> {
        let mut links: Vec<LinkKey> = self
            .0
            .links_touching(MAIN_WORLD, key.object_type.as_str(), &key.key)?
            .into_iter()
            .map(|link| {
                LinkKey::new(
                    FactKey::new(link.source_type, link.source),
                    link.link,
                    FactKey::new(link.target_type, link.target),
                )
            })
            .collect();
        links.sort();
        Ok(links)
    }

    fn predicate_members(
        &self,
        predicate: &PredicateQuery,
        limit: usize,
    ) -> Result<Option<Vec<PredicateReadMember>>, CellError> {
        let Some(objects) =
            predicate_objects(self.0, predicate, limit, predicate_scan::slice_bytes())?
        else {
            return Ok(None);
        };
        // OBS-EVIDENCE-1: a governed read never consumes a disputed source
        // subject, so a disputed current match refuses the commit rather
        // than being compared as an ordinary member.
        for object in &objects {
            self.0.refuse_disputed_subject(&object.key)?;
        }
        Ok(Some(objects.iter().map(PredicateObject::member).collect()))
    }

    fn has_link_target(
        &self,
        source: &FactKey,
        link: &str,
        excluded: &std::collections::BTreeSet<FactKey>,
    ) -> Result<Option<bool>, CellError> {
        crate::link_guard::has_link_target(self.0, source, link, excluded)
    }

    fn has_link_source(
        &self,
        source_type: &ObjectTypeName,
        target: &FactKey,
        link: &str,
        excluded: &std::collections::BTreeSet<FactKey>,
    ) -> Result<Option<bool>, CellError> {
        crate::link_guard::has_link_source(self.0, source_type, target, link, excluded)
    }

    fn link_targets(
        &self,
        source: &FactKey,
        link: &str,
    ) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
        let Some((source_type, _, _)) =
            self.0
                .root_row(MAIN_WORLD, source.object_type.as_str(), &source.key)?
        else {
            // A missing source has an empty adjacency set. If it appears
            // before this commit, the same complete-set comparison refuses.
            return Ok(Some(Vec::new()));
        };
        let limits = norn_ir::ResourceLimitProfile::norn_limits_v1().slice;
        let targets = self.0.link_targets_with_versions(
            MAIN_WORLD,
            &source_type,
            link,
            &source.key,
            usize::try_from(limits.max_records)
                .unwrap_or(usize::MAX)
                .saturating_add(1),
            limits.max_canonical_bytes,
        )?;
        let Some(targets) = targets else {
            return Ok(None);
        };
        if targets.len() > usize::try_from(limits.max_records).unwrap_or(usize::MAX) {
            return Ok(None);
        }
        let mut reads = Vec::with_capacity(targets.len());
        for (target, target_type, version) in targets {
            let key = LinkKey::new(source.clone(), link, FactKey::new(target_type, target));
            reads.push(LinkReadTarget {
                version: FactVersion(version),
                key,
            });
        }
        sort_link_read_targets(self.0, &mut reads);
        Ok(Some(reads))
    }
}

pub(crate) fn sort_link_read_targets<S: SqlEngine>(
    reader: &StoreReader<'_, S>,
    reads: &mut [LinkReadTarget],
) {
    reads.sort_by(|left, right| {
        let left_target_type = reader.canonical_type(left.key.target.object_type.as_str());
        let right_target_type = reader.canonical_type(right.key.target.object_type.as_str());
        (&left_target_type, &left.key.target.key).cmp(&(&right_target_type, &right.key.target.key))
    });
}

fn written_versions(body: &crate::store::ReceiptBody) -> Vec<WrittenVersion> {
    body.written
        .iter()
        .map(|row| WrittenVersion {
            key: FactKey::new(row.object_type.clone(), row.key.clone()),
            version: FactVersion(row.version),
        })
        .collect()
}

fn written_link_versions(body: &crate::store::ReceiptBody) -> Vec<WrittenLinkVersion> {
    body.linked
        .iter()
        .map(|row| WrittenLinkVersion {
            key: LinkKey::new(
                FactKey::new(row.object_type.clone(), row.source.clone()),
                row.link.clone(),
                FactKey::new(row.target_type.clone(), row.target.clone()),
            ),
            version: FactVersion(row.version),
        })
        .collect()
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: Serialize,
    C: Serialize,
    I: Serialize,
{
    /// The store batch of one kernel commit, at the driver's time.
    #[allow(
        clippy::too_many_lines,
        reason = "one conversion retains kernel CAS separately from trusted historical Function lineage"
    )]
    fn batch(&self, commit: &CellCommit<E, C, I>) -> Result<CommitBatch, CellError> {
        let mut writes = Vec::with_capacity(commit.writes.len());
        for write in &commit.writes {
            let object_type = write.key.object_type.as_str().to_owned();
            let key = write.key.key.clone();
            writes.push(match &write.mutation {
                FactMutation::Put { values } => FactWriteRow::Put {
                    object_type,
                    key,
                    values: values.clone(),
                },
                FactMutation::Delete => FactWriteRow::Delete { object_type, key },
            });
        }
        let mut effects = Vec::with_capacity(commit.effects.len());
        for effect in &commit.effects {
            effects.push(match effect {
                Effect::Perform(command) => EffectRow::Enqueue {
                    command: OutboxCommand {
                        command_id: command.id.0.clone(),
                        generation: command.generation.0,
                        idempotency_key: command.idempotency_key.0.clone(),
                        deadline: command.deadline.map(LogicalTime::as_millis),
                        command: to_runtime(command)?,
                    },
                },
                Effect::Schedule(timer) => EffectRow::Schedule {
                    timer: TimerEntry {
                        timer_id: timer.id.0.clone(),
                        due: timer.due.as_millis(),
                        timer: to_runtime(timer)?,
                    },
                },
                Effect::CancelTimer(id) => EffectRow::CancelTimer {
                    timer_id: id.0.clone(),
                },
            });
        }
        let links: Vec<LinkChange> = commit
            .links
            .iter()
            .map(|write| {
                let object_type = write.key.source.object_type.as_str().to_owned();
                let link = write.key.link.clone();
                let source = write.key.source.key.clone();
                let target = write.key.target.key.clone();
                let target_type = Some(write.key.target.object_type.as_str().to_owned());
                match &write.mutation {
                    LinkMutation::Add { values } => LinkChange::Add {
                        object_type,
                        link,
                        source,
                        target,
                        values: values.clone(),
                        target_type,
                    },
                    LinkMutation::Remove => LinkChange::Remove {
                        object_type,
                        link,
                        source,
                        target,
                        target_type,
                    },
                }
            })
            .collect();
        let marking_value_reads = commit
            .writes
            .iter()
            .filter(|write| write.expected.0 != 0)
            .map(|write| norn_kernel::FactExpectation {
                key: write.key.clone(),
                expected: write.expected,
            })
            .collect::<Vec<_>>();
        let marking_reads = [commit.reads.as_slice(), marking_value_reads.as_slice()].concat();
        let marking_events = self.rule_event_reads(&writes)?;
        // CAS-only expectations preserve destination values through the
        // writer's immutable snapshots. Only the kernel's declared reads are
        // decision inputs on ordinary turns; attributed rule/action turns also
        // retain reads folded into their write expectations by the kernel.
        let mut marking_reads =
            Self::occurrence_reads(commit, &marking_reads, !marking_events.is_empty());
        crate::link_guard::extend_predicate_marking_reads(
            &commit.predicate_reads,
            &mut marking_reads,
        );
        let marking_predicate_reads =
            crate::link_guard::predicate_marking_specs(&commit.predicate_reads);
        let mut marking_events = marking_events;
        let mut marking_historical_reads = Vec::new();
        // Function freshness and information lineage are separate contracts.
        // Resolve lineage from the cell-owned dispatch, never from a producer's
        // receipt. Dispatch snapshots survive destination-CAS/append-only
        // acceptance, refusals, and rescheduling just like ordinary read inputs.
        if let Some(Consumed::Result {
            command,
            generation,
        }) = &commit.consumes
            && let Some(pending) = self.store.read().pending_result(&command.0, generation.0)?
            && pending
                .command
                .command
                .get("payload")
                .and_then(|payload| payload.get("type"))
                .and_then(Value::as_str)
                == Some(crate::function_receipt::FUNCTION_PAYLOAD_TYPE)
        {
            self.dispatch_lineage(&pending, &mut marking_historical_reads, &mut marking_events)?;
        }
        for effect in &effects {
            if let EffectRow::Enqueue { command } = effect {
                Self::function_lineage(&command.command, &mut marking_reads, &mut marking_events);
            }
        }
        marking_historical_reads.sort_unstable_by(|left, right| {
            (&left.key, left.expected.0).cmp(&(&right.key, right.expected.0))
        });
        marking_historical_reads.dedup();
        marking_events.sort_unstable();
        marking_events.dedup();
        Ok(CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: self.scope.clone(),
            logical_time: self.now.as_millis(),
            consumes: commit.consumes.as_ref().map(consumption),
            writes,
            marking_reads,
            marking_reference_reads: Vec::new(),
            marking_property_reads: Vec::new(),
            marking_predicate_reads,
            marking_historical_reads,
            marking_value_reads,
            marking_occurrence_reads: None,
            marking_events,
            marking_declassifications: Vec::new(),
            facts: Vec::new(),
            links,
            events: commit
                .events
                .iter()
                .map(to_runtime)
                .collect::<Result<_, _>>()?,
            effects,
            ..CommitBatch::default()
        })
    }

    fn dispatch_lineage(
        &self,
        pending: &crate::read::PendingCommand,
        reads: &mut Vec<norn_kernel::FactExpectation>,
        events: &mut Vec<u64>,
    ) -> Result<(), CellError> {
        // One exact journal lookup, never a scan or a recursive walk. A retry
        // enqueue shares the preceding result commit, so its retained batch
        // already carries the complete materialized lineage of earlier runs.
        let Some(record) = self.store.local_export_record(pending.commit_seq)? else {
            events.push(0);
            return Ok(());
        };
        let batch = record.batch;
        if batch.world != MAIN_WORLD || batch.scope != self.scope
            || !batch.effects.iter().any(|effect| {
                matches!(effect, EffectRow::Enqueue { command } if command == &pending.command)
            })
        {
            return Err(CellError::HistoricalValueUnproven(
                "Function dispatch does not match its trusted enqueue record".to_owned(),
            ));
        }
        // The command-state snapshot was written alongside enqueue, under
        // every dispatch input (current reads, immutable events and prior
        // generation state). Its immutable classification freezes exactly
        // the visibility admitted then: a pre-dispatch declassification is
        // respected, and a later one cannot declassify in-flight inputs.
        let state_key = FactKey::new(
            crate::function_receipt::FUNCTION_COMMAND_TYPE,
            pending.command.command_id.as_str(),
        );
        let state = batch.writes.iter().find_map(|write| match write {
            FactWriteRow::Put {
                object_type,
                key,
                values,
            } if object_type == state_key.object_type.as_str() && key == &state_key.key => {
                values.get("state").and_then(|value| {
                    norn_ir::runtime::decode::<norn_kernel::result_reconciliation::CommandState>(
                        value,
                    )
                    .ok()
                })
            }
            FactWriteRow::Put { .. } | FactWriteRow::Delete { .. } => None,
        });
        if state.is_none_or(|state| {
            state.generation.0 != pending.command.generation
                || state.cancelled
                || state.accepted.is_some()
        }) {
            return Err(CellError::HistoricalValueUnproven(
                "Function enqueue lacks its exact dispatch-state snapshot".to_owned(),
            ));
        }
        let version = record
            .receipt
            .body
            .written
            .iter()
            .find(|row| {
                row.object_type == state_key.object_type.as_str() && row.key == state_key.key
            })
            .map(|row| row.version)
            .ok_or_else(|| {
                CellError::HistoricalValueUnproven(
                    "Function dispatch state lacks its committed version".to_owned(),
                )
            })?;
        reads.push(norn_kernel::FactExpectation {
            key: state_key,
            expected: FactVersion(version),
        });
        events.extend(batch.marking_events);
        Ok(())
    }

    fn function_lineage(
        command: &Value,
        reads: &mut Vec<norn_kernel::FactExpectation>,
        events: &mut Vec<u64>,
    ) {
        let Some(payload) = command.get("payload") else {
            return;
        };
        if payload.get("type").and_then(Value::as_str)
            != Some(crate::function_receipt::FUNCTION_PAYLOAD_TYPE)
        {
            return;
        }
        let invocation = payload.get("invocation").and_then(|value| {
            norn_ir::runtime::decode::<norn_ir::function::FunctionInvocation>(value).ok()
        });
        let Some(invocation) = invocation else {
            events.push(0); // Unproven dispatch attribution fails closed.
            return;
        };
        let mut pins = invocation.dependency.facts;
        for predicate in invocation.dependency.predicates {
            pins.extend(
                predicate
                    .members
                    .into_iter()
                    .map(|member| norn_ir::function::FactPin {
                        object_type: predicate.object_type.clone(),
                        key: member.key,
                        version: member.version,
                    }),
            );
        }
        // An epoch does not identify the historical members that contributed
        // values. Until that proof exists it cannot authorize public output.
        if !invocation.dependency.collections.is_empty() {
            events.push(0);
        }
        reads.extend(pins.into_iter().map(|pin| norn_kernel::FactExpectation {
            key: FactKey::new(pin.object_type, pin.key),
            expected: FactVersion(pin.version),
        }));
    }

    fn occurrence_reads(
        commit: &CellCommit<E, C, I>,
        marking_reads: &[norn_kernel::FactExpectation],
        attributed_rule: bool,
    ) -> Vec<norn_kernel::FactExpectation> {
        // Ordinary destination expectations retain property-value lineage;
        // they are not evidence of a classified decision predicate. Kernel
        // decisions may fold reads of written targets into their expectations,
        // so retain that full set for attributed rule/action turns.
        // Live link commits additionally fold `marking_value_reads` into
        // `Writer::link_read_markings` inside `Writer::apply_writes`.
        if attributed_rule
            || commit
                .writes
                .iter()
                .any(|write| write.key.object_type.as_str() == norn_kernel::ACTION_CALL_TYPE)
        {
            marking_reads.to_vec()
        } else {
            commit.reads.clone()
        }
    }

    fn rule_event_reads(&self, writes: &[FactWriteRow]) -> Result<Vec<u64>, CellError> {
        // Rule inputs include the immutable trigger event even when the
        // declared current-state slice is empty. Verify the recorded input
        // against its ledger source before admitting its receipt lineage.
        let mut marking_events = Vec::new();
        for write in writes {
            let FactWriteRow::Put {
                object_type,
                values,
                ..
            } = write
            else {
                continue;
            };
            if object_type != "norn.RuleRun"
                || values.get("outcome").and_then(Value::as_str) != Some("decided")
            {
                continue;
            }
            let seq = values
                .get("triggerSeq")
                .and_then(Value::as_i64)
                .and_then(|seq| u64::try_from(seq).ok())
                .filter(|seq| *seq > 0);
            let input = values
                .get("detail")
                .and_then(|detail| detail.get("inputs"))
                .and_then(|inputs| inputs.get("event"));
            let mut attributed = None;
            if let Some(seq) = seq {
                for entry in self.store.read().ledger_page(seq.saturating_sub(1), 1)? {
                    let event = entry.rule_input();
                    if entry.seq == seq && entry.world == MAIN_WORLD && input == Some(&event) {
                        attributed = Some(seq);
                    }
                }
            }
            marking_events.push(attributed.unwrap_or(0));
        }
        Ok(marking_events)
    }
}

fn build_settlement<E, C, I: Serialize>(
    commit: &CellCommit<E, C, I>,
    settlement: Settlement<I>,
) -> Result<Option<crate::store::ParkedSettlement>, CommitError<CellError>> {
    let Settlement::Record(input) = settlement else {
        return Ok(None);
    };
    let Some(Consumed::Result {
        command,
        generation,
    }) = &commit.consumes
    else {
        let reason = "a settlement needs a consumed result".to_owned();
        return Err(CommitError::Host(CellError::Encoding(reason)));
    };
    Ok(Some(crate::store::ParkedSettlement {
        command_id: command.0.clone(),
        generation: generation.0,
        outcome: to_runtime(&input).map_err(CommitError::Host)?,
    }))
}

fn due_timer<I: DeserializeOwned>(pending: &PendingTimer) -> Result<DueTimer<I>, CellError> {
    Ok(DueTimer {
        timer: from_runtime(&pending.timer.timer)?,
        incarnation: LedgerSeq(pending.commit_seq),
    })
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: DeserializeOwned,
    C: DeserializeOwned,
    I: DeserializeOwned,
{
    /// The pending commands, oldest first.
    ///
    /// # Errors
    ///
    /// Engine or decode errors.
    pub fn pending_commands(&self) -> Result<Vec<Command<C>>, CellError> {
        self.store
            .read()
            .pending_commands()?
            .into_iter()
            .map(|pending| from_runtime(&pending.command.command))
            .collect()
    }

    /// The pending timers, ordered by id.
    ///
    /// # Errors
    ///
    /// Engine or decode errors.
    pub fn pending_timers(&self) -> Result<Vec<DueTimer<I>>, CellError> {
        let mut timers = self
            .store
            .read()
            .pending_timers()?
            .into_iter()
            .filter(|pending| {
                !pending
                    .timer
                    .timer_id
                    .starts_with(crate::quantity::EXPIRY_TIMER_PREFIX)
            })
            .map(|pending| due_timer(&pending))
            .collect::<Result<Vec<DueTimer<I>>, CellError>>()?;
        timers.sort_by(|a, b| a.timer.id.cmp(&b.timer.id));
        Ok(timers)
    }

    /// Every committed ledger entry, in order: receipts joined with their
    /// events.
    ///
    /// # Errors
    ///
    /// Engine or decode errors.
    pub fn commits(&self) -> Result<Vec<CommitRecord<E>>, CellError> {
        let reader = self.store.read();
        let mut events: BTreeMap<u64, Vec<E>> = BTreeMap::new();
        for entry in reader.ledger(0)? {
            // A run start or a decision's resolution is the store's bookkeeping
            // event (RUN-LEDGER-1, DECISION-LEDGER-1); it stays in the
            // hash-chained ledger but is not an `E` to decode.
            if crate::flow_run::is_run_start(&entry.event)
                || crate::flow_run::is_run_question_read(&entry.event)
                || crate::decision_ledger::is_decision_resolved(&entry.event)
                || crate::decision_ledger::is_approval_refused(&entry.event)
                || crate::decision_ledger::is_approval_consumed(&entry.event)
                || crate::decision_ledger::is_step_call_owned(&entry.event)
            {
                continue;
            }
            events
                .entry(entry.commit_seq)
                .or_default()
                .push(from_runtime(&entry.event)?);
        }
        reader
            .receipts()?
            .into_iter()
            .map(|receipt| {
                let body = receipt.body;
                Ok(CommitRecord {
                    seq: LedgerSeq(body.commit_seq),
                    consumed: body.consumed.as_ref().map(consumed),
                    written: written_versions(&body),
                    linked: written_link_versions(&body),
                    events: events.remove(&body.commit_seq).unwrap_or_default(),
                })
            })
            .collect()
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    I: Serialize,
{
    /// Record the result of a previously claimed command generation.
    ///
    /// Returns `None` without writing when `command` is no longer the current
    /// unperformed head, so a late completion can never be attributed to a
    /// replacement generation.
    ///
    /// # Errors
    ///
    /// Serialization or SQLite errors.
    pub fn complete_perform(
        &mut self,
        command: &Command<C>,
        input: I,
    ) -> Result<Option<Performed<I>>, CellError> {
        let runtime = to_runtime(&input)?;
        if self
            .store
            .record_performed(&command.id.0, command.generation.0, &runtime)?
        {
            return Ok(Some(Performed {
                command: command.id.clone(),
                generation: command.generation,
                input,
            }));
        }
        // D1: if `command` is a superseded prior generation that was durably
        // claimed and has no attached outcome yet, journal its late evidence
        // durably via `RecordLateOutcome` so it survives export and restore
        // even before consumption or after compensation.
        if let Some(proof) = self
            .store
            .pending_late_dispatch_proof(&command.id.0, command.generation.0)?
        {
            let ok = crate::outbox_ledger::outcome_is_ok(&runtime);
            self.store.record_late_outcome(
                &self.scope,
                self.now.as_millis(),
                &command.id.0,
                proof,
                ok,
                &runtime,
            )?;
        }
        Ok(None)
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: Serialize + 'static,
    C: Serialize + DeserializeOwned,
    I: Serialize + DeserializeOwned,
{
    /// FORK-SIMULATE-1: in a fork, record `fixture`'s answer as the outbox
    /// head command's simulated result, with no claim and no dispatch, and
    /// return it for a commit to consume. A head that already has a result
    /// returns `None` and writes nothing; [`CellHost::perform`] redelivers it.
    ///
    /// # Errors
    ///
    /// `core.world.simulation_forbidden` outside a fork; store or decode
    /// errors.
    pub fn simulate_perform(
        &mut self,
        fixture: impl FnOnce(&Command<C>) -> I,
    ) -> Result<Option<Performed<I>>, CellError> {
        if self.store.fork_pin().is_none() {
            return Err(CellError::WorldSimulationForbidden);
        }
        let Some(head) = self.store.read().head_command()? else {
            return Ok(None);
        };
        if head.result.is_some() {
            return Ok(None);
        }
        let command: Command<C> = from_runtime(&head.command.command)?;
        let input = fixture(&command);
        if !self.store.record_simulated(
            &command.id.0,
            command.generation.0,
            &to_runtime(&input)?,
        )? {
            return Ok(None);
        }
        Ok(Some(Performed {
            command: command.id.clone(),
            generation: command.generation,
            input,
        }))
    }

    /// FORK-SIMULATE-1 (single-head atomic variant): record an already-encoded
    /// simulated result for the exact `(command_id, generation)` read by the
    /// caller, without re-reading the outbox head.
    pub(crate) fn record_simulated_head(
        &mut self,
        command_id: &str,
        generation: u64,
        outcome: &Value,
    ) -> Result<bool, CellError> {
        self.store.record_simulated(command_id, generation, outcome)
    }

    /// Admit one domain-neutral proposal and its ordered partition postings.
    /// All fact/link and quantity fences share one store transaction. Failure in
    /// any partition publishes nothing. The trusted caller supplies authorization.
    ///
    /// # Errors
    /// Shared commit admission, typed quantity refusals or changed-input reuse.
    pub fn commit_with_partition_postings(
        &mut self,
        commit: CellCommit<E, C, I>,
        requests: &[norn_ir::quantity_ledger::QuantityRequest],
        idempotency_key: &str,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_admitted(
            commit,
            CommitOptions {
                quantity: Some((requests, idempotency_key)),
                ..Default::default()
            },
        )
    }

    /// Commit trusted adapter outputs that were recomputed from the declared
    /// reads, including outputs equal to their prior serialized values.
    /// Ordinary preserved values retain the ordinary commit semantics.
    /// `derived` names properties of whole-object writes, never labels supplied
    /// by an executor; the store resolves their trusted input classifications.
    ///
    /// # Errors
    /// The ordinary commit refusals, or invalid derived-property attribution.
    pub fn commit_derived(
        &mut self,
        commit: CellCommit<E, C, I>,
        derived: &[(FactKey, Vec<String>)],
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_admitted(
            commit,
            CommitOptions {
                derived,
                ..Default::default()
            },
        )
    }

    /// Commit a kernel-prepared turn that creates a flow's run object, and
    /// record the run in the run ledger in the same transaction
    /// (RUN-LEDGER-1). The commit must create `start.run_id` as a
    /// `start.object_type` object; otherwise the store refuses
    /// `run.start_invalid` and nothing commits. A run id already started in
    /// this world refuses `run.exists`.
    ///
    /// # Errors
    /// A [`CommitError`]; nothing was applied.
    pub fn commit_run_start(
        &mut self,
        commit: CellCommit<E, C, I>,
        start: &crate::flow_run::RunStart,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let event = start.event().map_err(CommitError::Host)?;
        self.commit_admitted(
            commit,
            CommitOptions {
                bookkeeping: Some(event),
                ..Default::default()
            },
        )
    }

    /// Commit a kernel-prepared turn that consumes a parked decision's
    /// recorded result, and record the decision's resolution in the decision
    /// ledger in the same transaction (DECISION-LEDGER-1). The commit must
    /// consume exactly `resolved`'s command and generation, and the decision
    /// must be open; otherwise the store refuses (`decision.*`) and nothing
    /// commits.
    ///
    /// # Errors
    /// A [`CommitError`]; nothing was applied.
    pub fn commit_decision_resolution(
        &mut self,
        commit: CellCommit<E, C, I>,
        resolved: &crate::decision_ledger::DecisionResolved,
        settlement: Settlement<I>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let event = resolved.event().map_err(CommitError::Host)?;
        let settling = build_settlement(&commit, settlement)?;
        self.commit_admitted(
            commit,
            CommitOptions {
                bookkeeping: Some(event),
                settling,
                ..Default::default()
            },
        )
    }

    /// PARKED-1 (P3): commit a turn consuming a parked command's result,
    /// recording that result in the same transaction when `settlement` is
    /// [`Settlement::Record`]: no result is ever durable without the commit
    /// that consumes it.
    ///
    /// # Errors
    /// A [`CommitError`]; nothing was applied. `CommitError::Host` of
    /// `CellError::NotPending` when the parked result cannot be recorded.
    pub fn commit_settled(
        &mut self,
        commit: CellCommit<E, C, I>,
        settlement: Settlement<I>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let settling = build_settlement(&commit, settlement)?;
        self.commit_admitted(
            commit,
            CommitOptions {
                settling,
                ..Default::default()
            },
        )
    }

    /// S6c, S5a: run `act` with `events`, bookkeeping events, attached to
    /// the first commit it makes that carries none of its own, so that
    /// commit and its records are one transaction; detached afterwards on
    /// every return, whether or not anything committed.
    pub fn attributed<T>(
        &mut self,
        events: Vec<norn_ir::RuntimeValue>,
        act: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.attached = events;
        let answer = act(self);
        self.attached = Vec::new();
        answer
    }

    /// APPROVAL-RECOVERY-1: commit the refusal an approved action call got,
    /// alone, so the ledger records it and export replay rebuilds it. The
    /// decision must have approved a call with no refusal recorded yet;
    /// otherwise the store refuses (`approval.*`) and nothing commits.
    ///
    /// # Errors
    /// A [`CommitError`]; nothing was applied.
    pub fn commit_approval_refusal(
        &mut self,
        refused: &crate::decision_ledger::ApprovalRefused,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let event = refused.event().map_err(CommitError::Host)?;
        self.commit_admitted(
            CellCommit::empty(),
            CommitOptions {
                bookkeeping: Some(event),
                ..Default::default()
            },
        )
    }

    pub(crate) fn commit_observed_evidence(
        &mut self,
        commit: CellCommit<E, C, I>,
        authorization: &ObservationAuthorization,
        mapped: &[crate::mapping_bundle::MappingBundle],
    ) -> Result<CommitReceipt, CommitError<CellError>>
    where
        E: From<ObservationEvent>,
    {
        self.commit_observed_evidence_with_fence(
            commit,
            authorization,
            mapped,
            crate::source_cursor::SourceReportFence::default(),
        )
    }

    pub(crate) fn commit_observed_evidence_with_fence(
        &mut self,
        mut commit: CellCommit<E, C, I>,
        authorization: &ObservationAuthorization,
        mapped: &[crate::mapping_bundle::MappingBundle],
        source_fence: crate::source_cursor::SourceReportFence<'_>,
    ) -> Result<CommitReceipt, CommitError<CellError>>
    where
        E: From<ObservationEvent>,
    {
        if !authorization.validates(&commit) {
            return Err(CommitError::ObservationAuthorization);
        }
        let references = authorization.reference_reads(&commit).to_vec();
        authorization.append_findings(&mut commit);
        self.commit_admitted(
            commit,
            CommitOptions {
                authorization: Some(authorization),
                references: &references,
                mapped,
                source_fence,
                ..Default::default()
            },
        )
    }

    /// Admit one commit in `options.mode`: [`crate::function_receipt::ReceiptCommitMode`]
    /// decides how a consumed Function delivery is rechecked.
    #[allow(
        clippy::too_many_lines,
        reason = "shared admission and optional quantity data join one guarded transaction"
    )]
    pub(crate) fn commit_admitted(
        &mut self,
        mut commit: CellCommit<E, C, I>,
        options: CommitOptions<'_>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let CommitOptions {
            authorization,
            owned_rows,
            quantity,
            derived,
            references,
            property_reads,
            mapped,
            bookkeeping,
            mode,
            stamp,
            settling,
            source_fence,
        } = options;
        check_commit_identifiers(&commit)?;
        // Include the complete kernel input, including read/write expectations,
        // before defaults. The host's injected logical time is not retry input.
        let submitted = quantity
            .map(|(request, key)| {
                to_runtime(&(
                    MAIN_WORLD,
                    &self.scope,
                    key,
                    crate::store::QuantityBatch(request.to_vec()),
                    &commit,
                ))
            })
            .transpose()
            .map_err(CommitError::Host)?;
        // Exact submitted-intent retries reach the store before current-model
        // materialization; the store rechecks identity inside its transaction.
        let prior = if let Some((_, key)) = quantity {
            self.store
                .read()
                .receipt_by_idempotency_key(MAIN_WORLD, key)
                .map_err(CommitError::Host)?
        } else {
            None
        };
        if prior.is_none() {
            let store_model = self.store.model();
            let catalog = store_model
                .type_catalog()
                .with_governing_laws(store_model.law_artifacts());
            let model = CommitModel::new(&catalog);
            let reader = self.store.read();
            let view = GuardView(&reader);
            for write in &mut commit.writes {
                if let FactMutation::Put { values } = &mut write.mutation {
                    *values = catalog
                        .effective_object_values(&write.key.object_type, values)
                        .map_err(|error| CommitError::EffectiveValues {
                            key: write.key.clone(),
                            reason: error.to_string(),
                        })?;
                }
            }
            let link_values = commit
                .links
                .iter()
                .map(|write| match &write.mutation {
                    LinkMutation::Add { values } => model
                        .effective_link_values(&commit, &view, &write.key, values)
                        .map(Some),
                    LinkMutation::Remove => Ok(None),
                })
                .collect::<Result<Vec<_>, _>>()?;
            for (write, values) in commit.links.iter_mut().zip(link_values) {
                if let (LinkMutation::Add { values: stored }, Some(values)) =
                    (&mut write.mutation, values)
                {
                    *stored = values;
                }
            }
        }
        let mut batch = self.batch(&commit).map_err(CommitError::Host)?;
        // RUN-LEDGER-1 / DECISION-LEDGER-1: the store records the run start
        // or the decision's resolution in this commit's transaction; S6c,
        // S5a: else the events attached for it.
        // ACTOR-STAMP-1: attached and bookkeeping events count against the
        // stamped envelope with the commit's events and created links.
        if let Some(proof) = &stamp {
            let attached = if bookkeeping.is_some() {
                1
            } else {
                self.attached.len()
            };
            proof.check_events::<CellError>(
                commit
                    .events
                    .len()
                    .saturating_add(commit.links.len())
                    .saturating_add(attached),
            )?;
        }
        match bookkeeping {
            Some(event) => batch.events.push(event),
            None => batch.events.append(&mut self.attached),
        }
        // Only the non-serializable, kernel-bound proof reaches this path.
        // Persist additive occurrence inputs so export/restore replays the
        // same classification without trusting a serialized subtraction.
        batch
            .marking_reads
            .retain(|read| !references.contains(read));
        batch.marking_reference_reads = references.to_vec();
        batch.marking_property_reads = property_reads.to_vec();
        // A proven input-only patch preserves each old property's own labels
        // through immutable snapshots. Its CAS does not read every old value
        // to derive the changed fields; retain only actual expression operands.
        batch
            .marking_value_reads
            .retain(|read| !property_reads.iter().any(|(source, _)| source == read));
        batch.marking_derived_properties = derived.to_vec();
        if let Some((request, key)) = quantity {
            batch.quantity = Some(crate::store::QuantityBatch(request.to_vec()));
            batch.idempotency_key = Some(key.to_owned());
            if let Some(receipt) = prior {
                batch.logical_time = receipt.body.logical_time;
            }
        }
        let guard = |reader: &StoreReader<'_, S>| {
            crate::mapping_conflict::verify_source_fence_in_tx(reader, source_fence)
                .map_err(CommitError::Host)?;
            let mapping_proof = crate::link_guard::verify_mapping_links(reader, &commit, mapped)?;
            if authorization.is_none() {
                for key in commit
                    .reads
                    .iter()
                    .map(|r| &r.key)
                    .chain(commit.writes.iter().map(|w| &w.key))
                    .chain(references.iter().map(|r| &r.key))
                    .chain(property_reads.iter().map(|(r, _)| &r.key))
                    .chain(
                        commit
                            .links
                            .iter()
                            .flat_map(|w| [&w.key.source, &w.key.target]),
                    )
                {
                    reader
                        .refuse_disputed_subject(key)
                        .map_err(CommitError::Host)?;
                }
                for read in &commit.link_reads {
                    reader
                        .refuse_disputed_subject(&read.source)
                        .map_err(CommitError::Host)?;
                    for target in &read.targets {
                        reader
                            .refuse_disputed_subject(&target.key.target)
                            .map_err(CommitError::Host)?;
                    }
                }
                for member in commit.predicate_reads.iter().flat_map(|read| &read.members) {
                    // A member of no stored type holds no subject to dispute;
                    // the kernel's shape check refuses it.
                    if reader
                        .model()
                        .object_types()
                        .any(|defined| defined.name == member.key.object_type)
                    {
                        reader
                            .refuse_disputed_subject(&member.key)
                            .map_err(CommitError::Host)?;
                    }
                }
            }
            crate::link_guard::check_commit_link_slots(reader, &commit)?;
            let model = reader.model();
            let catalog = model
                .type_catalog()
                .with_governing_laws(model.law_artifacts());
            let model = CommitModel::new(&catalog);
            // ACTOR-STAMP-1: a creator stamp is its own kernel admission.
            // P3: the store writes only with the seal this check mints.
            let (seal, versions) = Proposed::new(&commit)
                .authorize_with(authorization, owned_rows, stamp)?
                .check(&model, &GuardView(reader))
                .map(Checked::seal)?;
            // RECEIPT-CONSUME-1: command authority and the deadline are
            // rechecked at the commit's own clock, under its write lock.
            let receipts = (&self.receipts, self.scope.as_str(), self.now, mode);
            crate::function_receipt::check_consumption(reader, &commit, &batch, receipts)?;
            Ok((seal, versions, mapping_proof))
        };
        match self.store.commit_guarded_submitted(
            &batch,
            submitted.as_ref(),
            settling.as_ref(),
            guard,
            &mut |_point| Ok(()),
        ) {
            Ok((CommitVersions { written, linked }, outcome)) => {
                let replayed = matches!(outcome, crate::store::CommitOutcome::Replayed(_));
                let body = &outcome.receipt().body;
                Ok(CommitReceipt {
                    seq: LedgerSeq(body.commit_seq),
                    written: if replayed {
                        written_versions(body)
                    } else {
                        written
                    },
                    linked: if replayed {
                        written_link_versions(body)
                    } else {
                        linked
                    },
                })
            }
            Err(GuardedError::Guard(refusal)) => Err(refusal),
            Err(GuardedError::Store(error)) => Err(error.into_commit_error()),
        }
    }

    fn commit_action_with_proofs(
        &mut self,
        commit: CellCommit<E, C, I>,
        stamp: Option<norn_kernel::CreatorStampProof>,
        proof: Option<&norn_kernel::action_commit::ActionReferenceReads>,
        quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        if proof.is_some_and(|p| !p.validates(&commit)) {
            return Err(CommitError::ObservationAuthorization);
        }
        let mut opts = CommitOptions {
            quantity: quantity.map(|(r, k)| (std::slice::from_ref(r), k)),
            stamp,
            ..Default::default()
        };
        if let Some(p) =
            proof.filter(|p| p.matches_governing_laws(self.store.model().law_artifacts()))
        {
            (opts.references, opts.property_reads) = (p.reference_reads(), p.property_reads());
        }
        self.commit_admitted(commit, opts)
    }
}

impl<E, C, I, S: SqlEngine> CellHost for SqliteCell<E, C, I, S>
where
    E: Serialize + 'static,
    C: Serialize + DeserializeOwned,
    I: Serialize + DeserializeOwned,
{
    type Event = E;
    type Command = C;
    type Input = I;
    type Error = CellError;

    fn load(&self, key: &FactKey) -> Result<FactState, CellError> {
        let reader = self.store.read();
        reader.refuse_disputed_subject(key)?;
        let version = version_of(&reader, key)?;
        let values = reader
            .object(MAIN_WORLD, key.object_type.as_str(), &key.key)?
            .map(|record| record.values);
        Ok(FactState { version, values })
    }

    fn supports_reference_reads(&self) -> bool {
        true
    }

    fn supports_projected_read(
        &self,
        object_type: &norn_ir::ObjectTypeName,
        properties: &[&str],
    ) -> bool {
        let model = self.store.model();
        let mut found = false;
        for def in model.object_types() {
            if !model.is_a(def.name.as_str(), object_type.as_str()) {
                continue;
            }
            found = true;
            let Ok(tables) = model.tables(def.name.as_str()) else {
                return false;
            };
            let physical = |property: &str| {
                tables.iter().any(|table| {
                    table
                        .columns
                        .iter()
                        .any(|col| col.property.as_str() == property && col.column.is_some())
                })
            };
            if !properties.iter().all(|property| physical(property)) {
                return false;
            }
        }
        found
    }

    fn load_reference(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, CellError> {
        let reader = self.store.read();
        let mut limits =
            ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
        limits.max_candidate_bytes_per_commit = max_bytes;
        limits.max_scan = 1;
        let mut budget = DecodeBudget::new(&limits);
        let version = version_of(&reader, key)?;
        let identity = reader.object_identity_with_budget(
            MAIN_WORLD,
            key.object_type.as_str(),
            &key.key,
            &mut budget,
        )?;
        let (concrete_type, values) = match identity {
            crate::reactive::BudgetedIdentityRead::Found { object_type, .. } => (
                Some(norn_ir::ObjectTypeName(object_type)),
                Some(BTreeMap::new()),
            ),
            crate::reactive::BudgetedIdentityRead::Missing => (None, None),
            crate::reactive::BudgetedIdentityRead::Exhausted => return Ok(None),
        };
        reader.refuse_disputed_subject(key)?;
        Ok(Some(BoundedFact {
            concrete_type,
            state: FactState { version, values },
        }))
    }

    fn load_projected(
        &self,
        key: &FactKey,
        properties: &[&str],
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, CellError> {
        if properties.is_empty() {
            return self.load_reference(key, max_bytes);
        }
        let reader = self.store.read();
        let profile = norn_ir::ResourceLimitProfile::norn_limits_v1();
        let mut limits = ReactiveLimits::from_profile(&profile);
        limits.max_candidate_bytes_per_commit = max_bytes;
        limits.max_scan = 1;
        let mut budget = DecodeBudget::new(&limits);
        let version = version_of(&reader, key)?;
        let state = match reader.object_properties_with_budget(
            MAIN_WORLD,
            key.object_type.as_str(),
            &key.key,
            properties,
            &mut budget,
        )? {
            BudgetedRead::Found(record) => BoundedFact {
                concrete_type: Some(norn_ir::ObjectTypeName(record.object_type)),
                state: FactState {
                    version,
                    values: Some(record.values),
                },
            },
            BudgetedRead::Missing => BoundedFact {
                concrete_type: None,
                state: FactState {
                    version,
                    values: None,
                },
            },
            BudgetedRead::Exhausted => return Ok(None),
        };
        reader.refuse_disputed_subject(key)?;
        Ok(Some(state))
    }

    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, CellError> {
        let reader = self.store.read();
        let profile = norn_ir::ResourceLimitProfile::norn_limits_v1();
        let mut limits = ReactiveLimits::from_profile(&profile);
        limits.max_candidate_bytes_per_commit = max_bytes;
        limits.max_scan = 1;
        let mut budget = DecodeBudget::new(&limits);
        let version = version_of(&reader, key)?;
        let state = match reader.object_with_budget(
            MAIN_WORLD,
            key.object_type.as_str(),
            &key.key,
            &mut budget,
        )? {
            BudgetedRead::Found(record) => BoundedFact {
                concrete_type: Some(norn_ir::ObjectTypeName(record.object_type)),
                state: FactState {
                    version,
                    values: Some(record.values),
                },
            },
            BudgetedRead::Missing => BoundedFact {
                concrete_type: None,
                state: FactState {
                    version,
                    values: None,
                },
            },
            BudgetedRead::Exhausted => return Ok(None),
        };
        reader.refuse_disputed_subject(key)?;
        Ok(Some(state))
    }

    /// RECEIPT-CONSUME-1: retained Function evidence, re-reconciled under
    /// this cell's scope, `main`, current clock and installed command
    /// authority ([`crate::function_receipt`]); unsupported without one.
    fn resolve_accepted_receipt(
        &self,
        reference: &norn_kernel::receipt_binding::ReceiptReference,
        manifest: &norn_ir::function::Digest,
    ) -> Result<
        Option<norn_kernel::receipt_binding::ReceiptBinding<JsonObject>>,
        norn_kernel::receipt_binding::ReceiptBindingError<CellError>,
    > {
        crate::function_receipt::resolve(self, reference, manifest)
    }

    fn load_link(&self, key: &LinkKey) -> Result<LinkState, CellError> {
        self.store.read().refuse_disputed_subject(&key.source)?;
        self.store.read().refuse_disputed_subject(&key.target)?;
        link_state(&self.store.read(), key)
    }

    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, CellError> {
        let reader = self.store.read();
        let objects =
            predicate_objects(&reader, predicate, max_members.saturating_add(1), max_bytes)?;
        if let Some(objects) = &objects {
            for object in objects {
                reader.refuse_disputed_subject(&object.key)?;
            }
        }
        Ok(objects)
    }

    fn read_predicate_for_action(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
        authorize: &mut dyn FnMut(&PredicateObject) -> bool,
    ) -> Result<PredicateActionRead, CellError> {
        crate::link_guard::read_predicate_for_action(
            &self.store.read(),
            predicate,
            max_members,
            max_bytes,
            authorize,
            predicate_objects,
        )
    }

    fn read_link_targets(
        &self,
        source: &FactKey,
        link: &str,
        max_targets: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
        let reader = self.store.read();
        reader.refuse_disputed_subject(source)?;
        let targets = reader.link_targets_with_versions(
            MAIN_WORLD,
            source.object_type.as_str(),
            link,
            &source.key,
            max_targets.saturating_add(1),
            max_key_bytes,
        )?;
        let Some(targets) = targets else {
            return Ok(None);
        };
        if targets.len() > max_targets {
            return Ok(None);
        }
        let mut reads = Vec::with_capacity(targets.len());
        for (target, target_type, version) in targets {
            let key = LinkKey::new(source.clone(), link, FactKey::new(target_type, target));
            reader.refuse_disputed_subject(&key.target)?;
            reads.push(LinkReadTarget {
                version: FactVersion(version),
                key,
            });
        }
        sort_link_read_targets(&reader, &mut reads);
        Ok(Some(reads))
    }

    fn commit(
        &mut self,
        commit: CellCommit<E, C, I>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_admitted(commit, CommitOptions::default())
    }

    fn commit_action_references(
        &mut self,
        commit: CellCommit<E, C, I>,
        proof: norn_kernel::action_commit::ActionReferenceReads,
        quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_action_with_proofs(commit, None, Some(&proof), quantity)
    }

    fn commit_action_quantity(
        &mut self,
        commit: CellCommit<E, C, I>,
        requests: &[norn_ir::quantity_ledger::QuantityRequest],
        idempotency_key: &str,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_with_partition_postings(commit, requests, idempotency_key)
    }

    fn commit_stamped(
        &mut self,
        commit: CellCommit<E, C, I>,
        proof: norn_kernel::CreatorStampProof,
        references: Option<norn_kernel::action_commit::ActionReferenceReads>,
        quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_action_with_proofs(commit, Some(proof), references.as_ref(), quantity)
    }

    fn commit_owned_rows(
        &mut self,
        commit: CellCommit<E, C, I>,
        proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let quantity = proof
            .quantity()
            .map(|(request, key)| (request.clone(), key.to_owned()));
        self.commit_admitted(
            commit,
            CommitOptions {
                owned_rows: Some(proof),
                quantity: quantity
                    .as_ref()
                    .map(|(request, key)| (std::slice::from_ref(request), key.as_str())),
                ..Default::default()
            },
        )
    }

    fn commit_observed(
        &mut self,
        commit: CellCommit<E, C, I>,
        authorization: ObservationAuthorization,
    ) -> Result<CommitReceipt, CommitError<CellError>>
    where
        E: From<ObservationEvent>,
    {
        self.commit_observed_evidence(commit, &authorization, &[])
    }

    fn perform(&mut self) -> Result<Option<Performed<I>>, CellError> {
        match self.claim_perform()? {
            ClaimOutcome::Empty | ClaimOutcome::HeadFenced { .. } => Ok(None),
            ClaimOutcome::Recorded { performed, .. } => Ok(Some(performed)),
            ClaimOutcome::Fresh(command) => {
                let input = (self.responder)(&command);
                self.complete_perform(&command, input)
            }
            ClaimOutcome::OutcomeUnknown(command) => Err(CellError::PerformOutcomeUnknown {
                command_id: command.id.0,
                generation: command.generation.0,
            }),
        }
    }

    fn observe(&mut self) -> Result<Option<Observed<I>>, CellError> {
        self.store
            .read()
            .pending_observations()?
            .into_iter()
            .next()
            .map(|pending| from_runtime(&pending.observed))
            .transpose()
    }

    fn clock(&mut self) -> Result<Option<DueTimer<I>>, CellError> {
        self.store
            .read()
            .due_timer(self.now.as_millis())?
            .map(|pending| due_timer(&pending))
            .transpose()
    }

    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), CellError> {
        self.published.push(receipt.clone());
        Ok(())
    }
}
