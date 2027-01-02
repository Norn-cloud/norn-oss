mod claim;
mod helpers;
mod v2_commit;

pub(crate) use helpers::{CommitAttachments, CommitOptions, CommitProofs};

use std::collections::BTreeMap;
use std::marker::PhantomData;
#[cfg(feature = "native")]
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use norn_ir::RuntimeValue as Value;
use norn_kernel::cell_host::{JsonObject, LinkMarkingsLookup, ObjectTypeName};
use norn_kernel::limits::{MAX_LIST_EDGES, MAX_LIST_KEY_BYTES};
use norn_kernel::{
    BoundedFact, CellCommit, CellHost, Checked, Command, CommitError, CommitModel, CommitReceipt,
    CommitVersions, CommitView, Consumed, DueTimer, Effect, FactKey, FactMutation, FactState,
    FactVersion, LedgerSeq, LinkKey, LinkMutation, LinkReadTarget, LinkState, LogicalTime,
    Observed, OwnedRowsCommitProof, Performed, PredicateActionRead, PredicateObject,
    PredicateQuery, PredicateReadMember, Proposed, SliceLimits, SliceMeter, WrittenLinkVersion,
    WrittenVersion, check_commit_identifiers,
};
use serde::{Serialize, de::DeserializeOwned};

#[cfg(feature = "native")]
use crate::engine::NativeEngine;
use crate::engine::{DefaultEngine, SqlEngine};
use crate::error::CellError;
use crate::model::Model;
use crate::predicate_scan::{self, predicate_objects};
use crate::reactive::{BudgetedRead, DecodeBudget, ReactiveLimits};
use crate::read::{HostReader, PendingTimer};
#[cfg(feature = "native")]
use crate::store::StoreOptions;
use crate::store::{
    At, CommitBatch, CommitOutcome, Consumption, EffectRow, FactWriteRow, GuardedError, HostStore,
    InstalledDefinitionInput, InstalledDefinitionSet, KeptValues, LinkChange, MAIN_WORLD,
    MarkingReveal, OutboxCommand, SystemWrite, TimerEntry,
};

use helpers::Publication;

pub(crate) struct VerifiedSubmission {
    base: u64,
    submitted: Box<CommitBatch>,
    versions: CommitVersions,
    keeps: Option<KeptValues>,
}

impl VerifiedSubmission {
    fn bind<E, C, I>(
        checked: Checked<'_, E, C, I>,
        batch: &CommitBatch,
        base: u64,
    ) -> Result<Self, CellError> {
        if lower_writes(checked.proposal()) != batch.writes {
            return Err(CellError::DefinitionSnapshotConflict);
        }
        Ok(Self {
            base,
            submitted: Box::new(batch.clone()),
            versions: checked.into_versions(),
            keeps: None,
        })
    }

    const fn admitted_by(mut self, admission: &Publication<'_>) -> Self {
        self.keeps = match admission {
            Publication::Standard => None,
            Publication::V2(admitted) => Some(KeptValues::of_action(admitted)),
        };
        self
    }

    pub(crate) const fn keeps(&self) -> Option<KeptValues> {
        self.keeps
    }

    pub(crate) fn event(
        checked: Checked<'_, Value, (), ()>,
        batch: &CommitBatch,
        base: u64,
    ) -> Result<Self, CellError> {
        let expected = CommitBatch {
            scope: batch.scope.clone(),
            world: MAIN_WORLD.to_owned(),
            logical_time: batch.logical_time,
            events: checked.proposal().events.clone(),
            ..CommitBatch::default()
        };
        if batch != &expected {
            return Err(CellError::DefinitionSnapshotConflict);
        }
        Self::bind(checked, batch, base)
    }

    pub(crate) fn validate(&self, batch: &CommitBatch, base: u64) -> Result<(), CellError> {
        let fresh = crate::store::decision::fresh(self.base, base);
        if !matches!(fresh, crate::store::decision::Route::Stage) || *self.submitted != *batch {
            return Err(CellError::DefinitionSnapshotConflict);
        }
        Ok(())
    }

    fn resolve_deletes<S: SqlEngine>(
        mut self,
        view: &HostReader<'_, S>,
        batch: &CommitBatch,
    ) -> Result<Self, CellError> {
        if self.versions.written.len() != batch.writes.len() {
            return Err(CellError::DefinitionSnapshotConflict);
        }
        for (write, expected) in batch.writes.iter().zip(&mut self.versions.written) {
            let FactWriteRow::Delete { object_type, key } = write else {
                continue;
            };
            let concrete = match view.root_row(&batch.world, object_type, key)? {
                Some((ty, _, _)) if view.model().is_a(&ty, object_type) => ty,
                Some(_) => return Err(CellError::DefinitionSnapshotConflict),
                None => view.deleted_type(
                    &batch.world,
                    None,
                    object_type,
                    key,
                    expected.version.0.saturating_sub(1),
                    expected.version.0,
                )?,
            };
            expected.key.object_type = ObjectTypeName(concrete);
        }
        Ok(self)
    }

    pub(crate) fn check_receipt(&self, body: &crate::store::ReceiptBody) -> Result<(), CellError> {
        if self.versions.written != written_versions(body)
            || self.versions.linked != written_link_versions(body)
        {
            return Err(CellError::DefinitionSnapshotConflict);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn inject_written_version(&mut self, version: norn_kernel::WrittenVersion) {
        self.versions.written.push(version);
    }

    pub(crate) fn versions(&self) -> CommitVersions {
        self.versions.clone()
    }
}

fn lower_writes<E, C, I>(commit: &CellCommit<E, C, I>) -> Vec<FactWriteRow> {
    commit
        .writes
        .iter()
        .map(|w| {
            let (object_type, key) = (w.key.object_type.as_str().to_owned(), w.key.key.clone());
            match &w.mutation {
                FactMutation::Put { values } => FactWriteRow::Put {
                    object_type,
                    key,
                    values: values.clone(),
                },
                FactMutation::Delete => FactWriteRow::Delete { object_type, key },
            }
        })
        .collect()
}

const fn at<'a>(scope: &'a str, world: &'a str, logical_time: u64) -> At<'a> {
    At {
        world,
        scope,
        logical_time,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Settlement<I> {
    #[default]
    Recorded,
    Record(I),
}

pub type Responder<C, I> = Box<dyn FnMut(&Command<C>) -> I + Send>;
pub use claim::ClaimOutcome;

pub struct SqliteCell<E, C, I, S: SqlEngine = DefaultEngine> {
    pub(crate) store: HostStore<S>,
    pub(crate) scope: String,
    now: LogicalTime,
    reached: Arc<AtomicU64>,
    responder: Responder<C, I>,
    published: Vec<CommitReceipt>,
    attached: Vec<Value>,
    direct: bool,
    pub(crate) receipts: crate::function_receipt::ReceiptHost,
    events: PhantomData<fn() -> E>,
}

#[derive(Debug)]
#[doc = "`pub struct Directly<'a, E, C, I, S: SqlEngine>(&'a mut SqliteCell<E, C, I, S>)`"]
pub struct Directly<'a, E, C, I, S: SqlEngine>(&'a mut SqliteCell<E, C, I, S>);

impl<E, C, I, S: SqlEngine> Drop for Directly<'_, E, C, I, S> {
    fn drop(&mut self) {
        self.0.direct = false;
        self.0.attached.clear();
    }
}

impl<E, C, I, S: SqlEngine> std::ops::Deref for Directly<'_, E, C, I, S> {
    type Target = SqliteCell<E, C, I, S>;
    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl<E, C, I, S: SqlEngine> std::ops::DerefMut for Directly<'_, E, C, I, S> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl<E, C, I, S: SqlEngine + std::fmt::Debug> std::fmt::Debug for SqliteCell<E, C, I, S> {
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
    pub fn new(
        mut store: HostStore<S>,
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
            reached: Arc::new(AtomicU64::new(now.as_millis())),
            responder: Box::new(responder),
            published: Vec::new(),
            attached: Vec::new(),
            direct: false,
            receipts: crate::function_receipt::ReceiptHost::default(),
            events: PhantomData,
        })
    }

    #[must_use]
    pub const fn store(&self) -> crate::CellStore<'_, S> {
        self.store.caller_store()
    }
    #[must_use]
    pub const fn owner(&self) -> &HostStore<S> {
        &self.store
    }

    pub fn reuse_compilation(&mut self, shared: &crate::Model) {
        self.store.reuse_compilation(shared);
    }

    #[must_use]
    pub fn into_store(self) -> HostStore<S> {
        self.store
    }
    #[must_use]
    pub const fn now(&self) -> LogicalTime {
        self.now
    }
    pub fn advance_to(&mut self, now: LogicalTime) {
        self.now = LogicalTime::from_millis(norn_kernel::timer_schedule::effective_now(
            now.as_millis(),
            self.now.as_millis(),
        ));
        self.reached.store(self.now.as_millis(), Ordering::SeqCst);
    }
    #[must_use]
    pub fn reached(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.reached)
    }
    #[must_use]
    pub fn published(&self) -> &[CommitReceipt] {
        &self.published
    }
    #[must_use]
    pub fn into_profile<E2>(self) -> SqliteCell<E2, C, I, S> {
        SqliteCell {
            store: self.store,
            scope: self.scope,
            now: self.now,
            reached: self.reached,
            responder: self.responder,
            published: self.published,
            attached: self.attached,
            direct: self.direct,
            receipts: self.receipts,
            events: PhantomData,
        }
    }

    pub fn fork_state(&self) -> Result<Option<crate::fork::ForkState>, CellError> {
        self.store.fork_state()
    }
    pub fn discard_fork(&mut self) -> Result<(), CellError> {
        self.store.discard_fork()
    }
    pub fn expire_fork(&mut self) -> Result<(), CellError> {
        self.store.expire_fork()
    }

    pub fn inject_mapping_page(
        &mut self,
        _: &[Observed<Value>],
        _: &crate::mapping_bundle::MappingInput,
    ) -> Result<crate::mapping_page::CapturedPage, CellError> {
        Err(CellError::Engine("v1 mapping ingestion removed".to_owned()))
    }
    pub fn try_mapping_page(
        &mut self,
        _: &str,
    ) -> Result<crate::mapping_page::PageAttempt, CellError> {
        Err(CellError::Engine("v1 mapping ingestion removed".to_owned()))
    }
    pub fn process_mapping_outcome(&mut self, _: &str) -> Result<crate::MappingOutcome, CellError> {
        Err(CellError::Engine("v1 mapping ingestion removed".to_owned()))
    }
    pub fn finish_mapping_page(&mut self, _: &str) -> Result<bool, CellError> {
        Err(CellError::Engine("v1 mapping ingestion removed".to_owned()))
    }

    fn idempotent_time(&self, key: &str) -> Result<u64, CellError> {
        Ok(self
            .store
            .read()
            .receipt_by_idempotency_key(MAIN_WORLD, key)?
            .map_or(self.now.as_millis(), |r| r.body.logical_time))
    }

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
            .map(|e| to_runtime(&e))
            .collect::<Result<Vec<_>, _>>()?;
        self.store.apply_system(
            &at(&self.scope, MAIN_WORLD, self.now.as_millis()),
            SystemWrite::HostEvents {
                idempotency_key: Some(idempotency_key.to_owned()),
                events,
            },
        )?;
        Ok(())
    }

    pub fn record_reveal(
        &mut self,
        idempotency_key: &str,
        reveal: &MarkingReveal,
    ) -> Result<CommitOutcome, CellError> {
        let t = self.idempotent_time(idempotency_key)?;
        let reveal = MarkingReveal {
            revealed_at: Some(t),
            ..reveal.clone()
        };
        self.store.apply_system(
            &at(&self.scope, MAIN_WORLD, t),
            SystemWrite::Privacy {
                idempotency_key: idempotency_key.to_owned(),
                event: reveal.ledger_event()?,
                declassification: None,
            },
        )
    }

    pub fn record_repeated_reveal(
        &mut self,
        reveal: &MarkingReveal,
    ) -> Result<CommitOutcome, CellError> {
        let (_, head) = self.store.read().ledger_tail()?;
        self.record_reveal(&format!("reveal::{head}"), reveal)
    }

    pub fn record_opened_reports(
        &mut self,
        idempotency_key: &str,
        opened: &crate::store::OpenedReports,
    ) -> Result<CommitOutcome, CellError> {
        let first = self
            .store
            .read()
            .receipt_by_idempotency_key(MAIN_WORLD, idempotency_key)?
            .is_none();
        let key = if first {
            idempotency_key.to_owned()
        } else {
            let (_, head) = self.store.read().ledger_tail()?;
            format!("reports::{head}")
        };
        let opened = crate::store::OpenedReports {
            revealed_at: self.now.as_millis(),
            ..opened.clone()
        };
        self.record_privacy_event(&key, opened.ledger_event()?)
    }

    pub fn record_emergency_access(
        &mut self,
        entry: &crate::store::EmergencyAccess,
    ) -> Result<CommitOutcome, CellError> {
        let (_, head) = self.store.read().ledger_tail()?;
        self.record_privacy_event(&format!("emergency-access:{head}"), entry.ledger_event()?)
    }

    pub fn record_sign_ins_ended(
        &mut self,
        ended: &crate::store::SignInsEnded,
    ) -> Result<CommitOutcome, CellError> {
        let (_, head) = self.store.read().ledger_tail()?;
        self.record_privacy_event(&format!("sign-ins-ended:{head}"), ended.ledger_event()?)
    }

    pub fn record_refused_acceptance(
        &mut self,
        attempt: &str,
        refused: &crate::store::RefusedAcceptance,
    ) -> Result<CommitOutcome, CellError> {
        self.record_privacy_event(
            &format!("review-refused:{attempt}"),
            refused.ledger_event()?,
        )
    }

    pub fn record_privacy_event(
        &mut self,
        idempotency_key: &str,
        event: Value,
    ) -> Result<CommitOutcome, CellError> {
        let t = self.idempotent_time(idempotency_key)?;
        self.store.apply_system(
            &at(&self.scope, MAIN_WORLD, t),
            SystemWrite::Privacy {
                idempotency_key: idempotency_key.to_owned(),
                event,
                declassification: None,
            },
        )
    }

    pub fn commit_quantity(
        &mut self,
        request: &norn_ir::quantity_ledger::QuantityRequest,
        idempotency_key: &str,
    ) -> Result<CommitOutcome, CellError> {
        if idempotency_key.is_empty() || idempotency_key.len() > 128 {
            return Err(norn_kernel::quantity::QuantityError::InvalidContract.into());
        }
        let t = self.idempotent_time(idempotency_key)?;
        self.store.apply_system(
            &at(&self.scope, MAIN_WORLD, t),
            SystemWrite::Quantity {
                idempotency_key: idempotency_key.to_owned(),
                request: Box::new(request.clone()),
                timer: None,
            },
        )
    }

    pub fn expire_quantity_due(&mut self) -> Result<bool, CellError> {
        let Some(pending) = self.store.read().due_quantity_timer(self.now.as_millis())? else {
            return Ok(false);
        };
        self.expire_quantity(&pending)?;
        Ok(true)
    }

    pub fn expire_quantity(&mut self, pending: &PendingTimer) -> Result<(), CellError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Deadline {
            world: String,
            ledger: String,
            reservation: String,
            due: u64,
        }
        let d: Deadline = from_runtime(&pending.timer.timer)?;
        let id = crate::quantity::expiry_timer_id(&d.world, &d.ledger, &d.reservation)?;
        let res = self
            .store
            .read()
            .quantity_reservation(&d.world, &d.ledger, &d.reservation)?
            .ok_or(norn_kernel::quantity::QuantityError::Corrupt)?;
        if id != pending.timer.timer_id
            || d.due != pending.timer.due
            || res.expires_at != d.due
            || !res.status.is_open()
        {
            return Err(norn_kernel::quantity::QuantityError::Corrupt.into());
        }
        let mut req = norn_ir::quantity_ledger::QuantityRequest {
            version: norn_ir::quantity_ledger::QUANTITY_CELL_VERSION.into(),
            ledger_id: d.ledger,
            balance_versions: Vec::new(),
            operation: norn_ir::quantity_ledger::QuantityOperation::Expire {
                reservation_id: d.reservation,
            },
        };
        req.balance_versions = self
            .store
            .read()
            .quantity_balance_versions(&d.world, &req)?;
        self.store.apply_system(
            &at(&self.scope, &d.world, self.now.as_millis()),
            SystemWrite::Quantity {
                idempotency_key: format!("{id}:{}", pending.commit_seq),
                request: Box::new(req),
                timer: Some((id, pending.commit_seq)),
            },
        )?;
        Ok(())
    }

    pub fn executions(&self) -> Result<u64, CellError> {
        self.store.read().executions()
    }

    pub fn install_definitions(
        &mut self,
        candidate: Model,
        input: InstalledDefinitionInput,
        expected: Option<u64>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        let installed = self
            .store
            .install_definitions(candidate, input, expected, &self.scope)?;
        self.advance_to(LogicalTime::from_millis(installed.installed_at));
        Ok(installed)
    }

    pub fn install_reviewed_definitions(
        &mut self,
        candidate: Model,
        input: &InstalledDefinitionInput,
        expected: Option<u64>,
        snapshot: &crate::store::DefinitionSnapshot,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.install_definitions_by(candidate, input, expected, (Some(snapshot), None))
    }

    #[doc = "`pub fn install_definitions_by(&mut self, candidate: Model, input: &InstalledDefinitionInput, expected: Option<u64>, (snapshot, by): (Option<&crate::store::DefinitionSnapshot>, Option<&crate::promotion::Installer>)) -> Result<InstalledDefinitionSet, CellError>`\n\n# Errors\n\n`Result<InstalledDefinitionSet, CellError>`"]
    pub fn install_definitions_by(
        &mut self,
        candidate: Model,
        input: &InstalledDefinitionInput,
        expected: Option<u64>,
        (snapshot, by): (
            Option<&crate::store::DefinitionSnapshot>,
            Option<&crate::promotion::Installer>,
        ),
    ) -> Result<InstalledDefinitionSet, CellError> {
        let installed = self.store.install_definitions_at(
            candidate,
            input,
            (expected, snapshot, by),
            &self.scope,
        )?;
        self.advance_to(LogicalTime::from_millis(installed.installed_at));
        Ok(installed)
    }

    pub fn install_definitions_riding(
        &mut self,
        candidate: Model,
        input: &InstalledDefinitionInput,
        expected: Option<u64>,
        riding: &[crate::retained::RetainedDefinitionChange],
    ) -> Result<InstalledDefinitionSet, CellError> {
        let installed = self.store.install_definitions_riding(
            candidate,
            input,
            expected,
            &self.scope,
            riding,
        )?;
        self.advance_to(LogicalTime::from_millis(installed.installed_at));
        Ok(installed)
    }

    pub fn check_definitions(
        &self,
        candidate: &Model,
        input: &InstalledDefinitionInput,
        expected: Option<u64>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.store
            .check_definitions_in_scope(candidate, input, expected, &self.scope)
    }
}

#[cfg(feature = "native")]
impl<E, C, I> SqliteCell<E, C, I, NativeEngine> {
    pub fn open(
        path: &Path,
        model: Model,
        options: StoreOptions,
        scope: impl Into<String>,
        responder: impl FnMut(&Command<C>) -> I + Send + 'static,
    ) -> Result<Self, CellError> {
        Self::new(HostStore::open(path, model, options)?, scope, responder)
    }
    pub fn open_in_memory(
        model: Model,
        scope: impl Into<String>,
        responder: impl FnMut(&Command<C>) -> I + Send + 'static,
    ) -> Result<Self, CellError> {
        Self::new(HostStore::open_in_memory(model)?, scope, responder)
    }
}

impl<E, C, I: Serialize, S: SqlEngine> SqliteCell<E, C, I, S> {
    pub fn inject(&mut self, observed: &Observed<I>) -> Result<bool, CellError> {
        self.store.inject(&observed.id.0, &to_runtime(observed)?)
    }
}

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

#[derive(Debug, Clone, PartialEq)]
pub struct CommitRecord<E> {
    pub seq: LedgerSeq,
    pub consumed: Option<Consumed>,
    pub written: Vec<WrittenVersion>,
    pub linked: Vec<WrittenLinkVersion>,
    pub events: Vec<E>,
}

pub(crate) fn to_runtime<T: Serialize + ?Sized>(value: &T) -> Result<Value, CellError> {
    norn_ir::runtime::encode(value).map_err(CellError::Encoding)
}
fn from_runtime<T: DeserializeOwned>(value: &Value) -> Result<T, CellError> {
    norn_ir::runtime::decode(value).map_err(CellError::Encoding)
}
pub(crate) fn version_of<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    key: &FactKey,
) -> Result<FactVersion, CellError> {
    reader
        .version(MAIN_WORLD, key.object_type.as_str(), &key.key)
        .map(FactVersion)
}
pub(crate) fn link_state<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    key: &LinkKey,
) -> Result<LinkState, CellError> {
    crate::link_guard::link_state(reader, key)
}

fn load_link_targets<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    source: &FactKey,
    source_type: &str,
    link: &str,
    limits: SliceLimits,
) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
    let max_targets = usize::try_from(limits.max_records).unwrap_or(usize::MAX);
    let Some(targets) = reader.link_targets_with_versions(
        MAIN_WORLD,
        source_type,
        link,
        &source.key,
        max_targets.saturating_add(1),
        limits.max_canonical_bytes,
    )?
    else {
        return Ok(None);
    };
    let mut meter = SliceMeter::new(limits);
    let mut reads = Vec::with_capacity(targets.len());
    for (target, target_type, version) in targets {
        let bytes = u64::try_from(target.len()).unwrap_or(u64::MAX);
        if meter.admit_record(bytes, 1).is_err() {
            return Ok(None);
        }
        reads.push(LinkReadTarget {
            version: FactVersion(version),
            key: LinkKey::new(source.clone(), link, FactKey::new(target_type, target)),
        });
    }
    sort_link_read_targets(reader, &mut reads);
    Ok(Some(reads))
}

pub(crate) struct GuardView<'r, 'c, S: SqlEngine>(pub(crate) &'r HostReader<'c, S>);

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
            .map(|(c, _, _)| ObjectTypeName(c)))
    }
    fn link_version(&self, key: &LinkKey) -> Result<FactVersion, CellError> {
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
            .map(|r| r.values))
    }
    fn bounded_links_of(
        &self,
        key: &FactKey,
        max_records: usize,
        max_bytes: usize,
    ) -> Result<Option<Vec<LinkKey>>, CellError> {
        helpers::bounded_links_of(self.0, key, max_records, max_bytes)
    }
    fn links_of(&self, key: &FactKey) -> Result<Vec<LinkKey>, CellError> {
        helpers::links_of(self.0, key)
    }
    fn predicate_members(
        &self,
        predicate: &PredicateQuery,
        limit: usize,
    ) -> Result<Option<Vec<PredicateReadMember>>, CellError> {
        Ok(
            predicate_objects(self.0, predicate, limit, predicate_scan::slice_bytes())?
                .map(|objs| objs.iter().map(PredicateObject::member).collect()),
        )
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
        source_types: &[ObjectTypeName],
        target: &FactKey,
        link: &str,
        excluded: &std::collections::BTreeSet<FactKey>,
    ) -> Result<Option<bool>, CellError> {
        crate::link_guard::has_link_source(self.0, source_types, target, link, excluded)
    }
    fn link_targets(
        &self,
        source: &FactKey,
        link: &str,
    ) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
        let Some((src_ty, _, _)) =
            self.0
                .root_row(MAIN_WORLD, source.object_type.as_str(), &source.key)?
        else {
            return Ok(Some(Vec::new()));
        };
        let slice = norn_ir::ResourceLimitProfile::norn_limits_v1().slice;
        let limits = SliceLimits {
            max_records: slice
                .max_records
                .max(u32::try_from(MAX_LIST_EDGES).unwrap_or(u32::MAX)),
            max_canonical_bytes: slice.max_canonical_bytes.max(MAX_LIST_KEY_BYTES),
            ..slice
        };
        load_link_targets(self.0, source, &src_ty, link, limits)
    }
    fn link_sources(
        &self,
        target: &FactKey,
        held: (&ObjectTypeName, &str),
    ) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
        let limits = (MAX_LIST_EDGES, MAX_LIST_KEY_BYTES);
        crate::link_guard::link_sources(self.0, target, held, limits)
    }
}

pub(crate) fn sort_link_read_targets<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    reads: &mut [LinkReadTarget],
) {
    reads.sort_by(|l, r| {
        let (lt, rt) = (
            reader.canonical_type(l.key.target.object_type.as_str()),
            reader.canonical_type(r.key.target.object_type.as_str()),
        );
        (&lt, &l.key.target.key).cmp(&(&rt, &r.key.target.key))
    });
}

fn written_versions(body: &crate::store::ReceiptBody) -> Vec<WrittenVersion> {
    body.written
        .iter()
        .map(|r| WrittenVersion {
            key: FactKey::new(r.object_type.clone(), r.key.clone()),
            version: FactVersion(r.version),
        })
        .collect()
}

fn written_link_versions(body: &crate::store::ReceiptBody) -> Vec<WrittenLinkVersion> {
    body.linked
        .iter()
        .map(|r| WrittenLinkVersion {
            key: LinkKey::new(
                FactKey::new(r.object_type.clone(), r.source.clone()),
                r.link.clone(),
                FactKey::new(r.target_type.clone(), r.target.clone()),
            ),
            version: FactVersion(r.version),
        })
        .collect()
}

fn single_read_budget(max_bytes: u64) -> DecodeBudget {
    let mut limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
    limits.max_candidate_bytes_per_commit = max_bytes;
    limits.max_scan = 1;
    DecodeBudget::new(&limits)
}

fn budgeted_to_bounded(version: FactVersion, read: BudgetedRead) -> Option<BoundedFact> {
    match read {
        BudgetedRead::Found(r) => Some(BoundedFact {
            concrete_type: Some(ObjectTypeName(r.object_type)),
            state: FactState {
                version,
                values: Some(r.values),
            },
        }),
        BudgetedRead::Missing => Some(BoundedFact {
            concrete_type: None,
            state: FactState {
                version,
                values: None,
            },
        }),
        BudgetedRead::Exhausted => None,
    }
}

impl<E: Serialize, C: Serialize, I: Serialize, S: SqlEngine> SqliteCell<E, C, I, S> {
    #[allow(
        clippy::too_many_lines,
        reason = "lowers CommitBatch writes, links, effects and lineage together"
    )]
    fn batch(&self, commit: &CellCommit<E, C, I>) -> Result<CommitBatch, CellError> {
        let writes = lower_writes(commit);
        let effects: Vec<_> = commit
            .effects
            .iter()
            .map(|e| match e {
                Effect::Perform(c) => Ok(EffectRow::Enqueue {
                    command: OutboxCommand {
                        enqueue_position: None,
                        command_id: c.id.0.clone(),
                        generation: c.generation.0,
                        idempotency_key: c.idempotency_key.0.clone(),
                        deadline: c.deadline.map(LogicalTime::as_millis),
                        command: to_runtime(c)?,
                    },
                }),
                Effect::Schedule(t) => Ok(EffectRow::Schedule {
                    timer: TimerEntry {
                        timer_id: t.id.0.clone(),
                        due: t.due.as_millis(),
                        timer: to_runtime(t)?,
                    },
                }),
                Effect::CancelTimer(id) => Ok(EffectRow::CancelTimer {
                    timer_id: id.0.clone(),
                }),
            })
            .collect::<Result<_, CellError>>()?;
        let links: Vec<_> = commit
            .links
            .iter()
            .map(|w| {
                let (object_type, link, source, target, target_type) = (
                    w.key.source.object_type.as_str().to_owned(),
                    w.key.link.clone(),
                    w.key.source.key.clone(),
                    w.key.target.key.clone(),
                    Some(w.key.target.object_type.as_str().to_owned()),
                );
                match &w.mutation {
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
        let marking_value_reads: Vec<_> = commit
            .writes
            .iter()
            .filter(|w| w.expected.0 != 0)
            .map(|w| norn_kernel::FactExpectation {
                key: w.key.clone(),
                expected: w.expected,
            })
            .collect();
        let mut marking_events = self.rule_event_reads(&writes)?;
        let mut marking_reads = if !marking_events.is_empty()
            || commit
                .writes
                .iter()
                .any(|w| w.key.object_type.as_str() == norn_kernel::ACTION_CALL_TYPE)
        {
            [commit.reads.as_slice(), marking_value_reads.as_slice()].concat()
        } else {
            commit.reads.clone()
        };
        crate::link_guard::extend_predicate_marking_reads(
            &commit.predicate_reads,
            &mut marking_reads,
        );
        let marking_predicate_reads =
            crate::link_guard::predicate_marking_specs(&commit.predicate_reads);
        let mut marking_historical_reads = Vec::new();
        if let Some(Consumed::Result {
            command,
            generation,
        }) = &commit.consumes
            && let Some(pending) = self.store.read().pending_result(&command.0, generation.0)?
            && crate::function_receipt::is_function_dispatch_command(&pending.command.command)
        {
            self.dispatch_lineage(&pending, &mut marking_historical_reads, &mut marking_events)?;
        }
        for eff in &effects {
            if let EffectRow::Enqueue { command } = eff {
                crate::function_receipt::collect_dispatch_lineage(
                    &command.command,
                    &commit.writes,
                    &mut marking_reads,
                    &mut marking_events,
                );
            }
        }
        marking_historical_reads
            .sort_unstable_by(|l, r| (&l.key, l.expected.0).cmp(&(&r.key, r.expected.0)));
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
            marking_predicate_reads,
            marking_historical_reads,
            marking_value_reads,
            marking_events,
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

    fn rule_event_reads(&self, writes: &[FactWriteRow]) -> Result<Vec<u64>, CellError> {
        let mut out = Vec::new();
        for w in writes {
            let FactWriteRow::Put {
                object_type,
                values,
                ..
            } = w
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
                .and_then(|s| u64::try_from(s).ok())
                .filter(|s| *s > 0);
            let input = values
                .get("detail")
                .and_then(|d| d.get("inputs"))
                .and_then(|i| i.get("event"));
            let mut attributed = None;
            if let Some(seq) = seq {
                for entry in self.store.read().ledger_page(seq.saturating_sub(1), 1)? {
                    if entry.seq == seq
                        && entry.world == MAIN_WORLD
                        && input == Some(&entry.rule_input())
                    {
                        attributed = Some(seq);
                    }
                }
            }
            out.push(attributed.unwrap_or(0));
        }
        Ok(out)
    }
}

impl<E, C, I: Serialize, S: SqlEngine> SqliteCell<E, C, I, S> {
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
        if let Some(proof) = self
            .store
            .pending_late_dispatch_proof(&command.id.0, command.generation.0)?
        {
            self.store.record_late_outcome(
                &self.scope,
                self.now.as_millis(),
                &command.id.0,
                proof,
                crate::outbox_ledger::outcome_is_ok(&runtime),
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
    pub fn commit_with_partition_postings(
        &mut self,
        commit: CellCommit<E, C, I>,
        requests: &[norn_ir::quantity_ledger::QuantityRequest],
        idempotency_key: &str,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_admitted(
            commit,
            CommitOptions::default().with_quantity(requests, idempotency_key),
        )
    }

    pub fn attributed<T>(&mut self, events: Vec<Value>, act: impl FnOnce(&mut Self) -> T) -> T {
        self.attached = events;
        let answer = act(self);
        self.attached = Vec::new();
        answer
    }

    #[doc = "`pub fn directly(&mut self, keys: Option<Vec<Value>>) -> Directly<'_, E, C, I, S>`"]
    pub fn directly(&mut self, keys: Option<Vec<Value>>) -> Directly<'_, E, C, I, S> {
        self.direct = keys.is_some();
        self.attached = keys.unwrap_or_default();
        Directly(self)
    }

    #[doc = "`pub fn move_subject_key(&mut self, event: &crate::subject_keys::SubjectKeyEvent, held: crate::subject_keys::SubjectKeyState) -> Result<CommitOutcome, CellError>`\n\n# Errors\n\n`Result<CommitOutcome, CellError>`"]
    pub fn move_subject_key(
        &mut self,
        event: &crate::subject_keys::SubjectKeyEvent,
        held: crate::subject_keys::SubjectKeyState,
    ) -> Result<CommitOutcome, CellError> {
        self.store
            .move_subject_key((&self.scope, self.now.as_millis()), event, held)
    }

    #[doc = "`pub fn keep_personal_service(&mut self, service: &crate::subject_keys::PersonalService) -> Result<CommitOutcome, CellError>`\n\n# Errors\n\n`Result<CommitOutcome, CellError>`"]
    pub fn keep_personal_service(
        &mut self,
        service: &crate::subject_keys::PersonalService,
    ) -> Result<CommitOutcome, CellError> {
        self.store
            .keep_personal_service((&self.scope, self.now.as_millis()), service)
    }

    fn normalize_commit_values(
        &self,
        commit: &mut CellCommit<E, C, I>,
        admission: &Publication<'_>,
    ) -> Result<(), CommitError<CellError>> {
        let catalog = self.store.model().type_catalog();
        let normalize = |object_type: &ObjectTypeName, values: &_| match admission {
            Publication::Standard => catalog.effective_object_values(object_type, values),
            Publication::V2(_) => catalog
                .normalized_object_values(object_type, values)
                .map(|(values, _)| values),
        };
        let normalized = commit
            .writes
            .iter()
            .map(|w| match &w.mutation {
                FactMutation::Put { values } => normalize(&w.key.object_type, values)
                    .map(Some)
                    .map_err(|e| CommitError::EffectiveValues {
                        key: w.key.clone(),
                        reason: e.to_string(),
                    }),
                FactMutation::Delete => Ok(None),
            })
            .collect::<Result<Vec<_>, _>>()?;
        for (w, next) in commit.writes.iter_mut().zip(normalized) {
            if let (FactMutation::Put { values }, Some(next)) = (&mut w.mutation, next) {
                *values = next;
            }
        }
        Ok(())
    }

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
            proofs: CommitProofs { owned_rows, stamp },
            attachments:
                CommitAttachments {
                    quantity,
                    quantity_auto_fence,
                    bookkeeping,
                    settling,
                    hold,
                },
            derived,
            references,
            property_reads,
            explained,
            write_lineage,
            action_call_markings,
            result_sources,
            admission,
        } = options;
        check_commit_identifiers(&commit)?;
        let submitted = quantity
            .map(|(req, key)| {
                to_runtime(&(
                    MAIN_WORLD,
                    &self.scope,
                    key,
                    crate::store::QuantityBatch(req.to_vec()),
                    &commit,
                ))
            })
            .transpose()
            .map_err(CommitError::Host)?;
        let normalization_error = match self.normalize_commit_values(&mut commit, &admission) {
            Ok(()) => None,
            Err(error) if quantity.is_some() => Some(error),
            Err(error) => return Err(error),
        };
        let mut batch = self.batch(&commit).map_err(CommitError::Host)?;
        if batch
            .events
            .iter()
            .chain(&self.attached)
            .any(crate::timer_hold::is_timer_event)
        {
            return Err(CommitError::Host(CellError::Engine(
                "this event type is written only by the timer host".into(),
            )));
        }
        if batch.events.iter().any(crate::subject_keys::is_key_event)
            || (!self.direct && self.attached.iter().any(crate::subject_keys::is_key_event))
        {
            return Err(CommitError::Host(CellError::ComputeRefused(
                crate::subject_keys::KEY_MOVED,
            )));
        }
        let has_bookkeeping = bookkeeping.is_some();
        let bookkeeping_head = if let Some((event, expected_head)) = bookkeeping {
            batch.events.push(event);
            expected_head
        } else {
            batch.events.extend(self.attached.iter().cloned());
            None
        };
        batch.marking_reads.retain(|r| !references.contains(r));
        batch.marking_reference_reads = references.to_vec();
        batch.marking_property_reads = property_reads.to_vec();
        if let Some(lineage) = write_lineage {
            batch.marking_property_reads = lineage.counter_reads().to_vec();
            batch.marking_write_reads = lineage.value_reads().to_vec();
        }
        batch.marking_value_reads.retain(|r| !explained.contains(r));
        batch.marking_derived_properties = derived.to_vec();
        batch.marking_action_call_labels = action_call_markings;
        batch.result_sources = result_sources;
        if let Some((request, key)) = quantity {
            batch.quantity = Some(crate::store::QuantityBatch(request.to_vec()));
            batch.idempotency_key = Some(key.to_owned());
        }
        let guard = |reader: &HostReader<'_, S>| {
            if let Some(error) = normalization_error {
                return Err(error);
            }
            if let Some(head) = bookkeeping_head
                && reader.head_commit_seq().map_err(CommitError::Host)? != head
            {
                return Err(CommitError::Host(CellError::Engine(
                    "the cell changed during action timer evaluation".into(),
                )));
            }
            crate::link_guard::check_commit_link_slots(reader, &commit)?;
            crate::subject_keys::guard_writes(reader, &commit, &batch.events, self.direct)?;
            if let Publication::V2(admitted) = admission {
                v2_commit::hold_claim_fences(reader, &commit, admitted.fences())?;
                admitted.check_publication(&commit, |key| {
                    version_of(reader, key).map_err(CommitError::Host)
                })?;
            }
            let model = reader.model();
            let catalog = model.action_catalog();
            let checked = Proposed::new(&commit)
                .authorize(owned_rows, stamp)?
                .check(&CommitModel::new(&catalog), &GuardView(reader))?;
            crate::function_receipt::check_consumption(
                reader,
                &commit,
                &batch,
                (&self.receipts, self.scope.as_str(), self.now),
            )?;
            if let Some(attached) = &hold {
                attached.held.set(
                    reader
                        .write_hold(attached.timer_id, attached.incarnation, attached.hold)
                        .map_err(CommitError::Host)?,
                );
                if attached.held.get().is_none() {
                    return Err(CommitError::Host(CellError::Engine(
                        "the timer is no longer pending".into(),
                    )));
                }
            }
            let base = reader.head_commit_seq().map_err(CommitError::Host)?;
            VerifiedSubmission::bind(checked, &batch, base)
                .and_then(|proof| proof.resolve_deletes(reader, &batch))
                .map(|proof| proof.admitted_by(&admission))
                .map_err(CommitError::Host)
        };
        match self.store.commit_guarded_submitted_with_fence(
            &batch,
            submitted.as_ref(),
            settling.as_ref(),
            quantity_auto_fence,
            &commit.link_reads,
            guard,
            &mut |_| Ok(()),
        ) {
            Ok((CommitVersions { linked, .. }, outcome)) => {
                if !has_bookkeeping {
                    self.attached.clear();
                }
                let body = &outcome.receipt().body;
                let linked = if matches!(outcome, CommitOutcome::Replayed(_)) {
                    written_link_versions(body)
                } else {
                    linked
                };
                Ok(CommitReceipt {
                    seq: LedgerSeq(body.commit_seq),
                    written: written_versions(body),
                    linked,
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
        quantity: Option<(
            &norn_ir::quantity_ledger::QuantityRequest,
            &str,
            norn_kernel::QuantityFenceMode,
        )>,
        admission: Publication<'_>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        if proof.is_some_and(|p| !p.validates(&commit)) {
            return Err(CommitError::ObservationAuthorization);
        }
        let mut opts = CommitOptions::for_action_proofs(stamp, quantity);
        opts.apply_reference_proof(proof, self.store.model());
        opts.admission = admission;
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
        let r = self.store.read();
        Ok(FactState {
            version: version_of(&r, key)?,
            values: r
                .object(MAIN_WORLD, key.object_type.as_str(), &key.key)?
                .map(|rec| rec.values),
        })
    }
    fn supports_reference_reads(&self) -> bool {
        true
    }
    fn supports_v2_commit(&self) -> bool {
        true
    }

    fn supports_projected_read(&self, object_type: &ObjectTypeName, properties: &[&str]) -> bool {
        let (model, mut found) = (self.store.model(), false);
        for def in model
            .object_types()
            .filter(|d| model.is_a(d.name.as_str(), object_type.as_str()))
        {
            found = true;
            let Ok(tables) = model.tables(def.name.as_str()) else {
                return false;
            };
            if !properties.iter().all(|p| {
                tables.iter().any(|t| {
                    t.columns
                        .iter()
                        .any(|c| c.property.as_str() == *p && c.column.is_some())
                })
            }) {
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
        let (reader, mut budget) = (self.store.read(), single_read_budget(max_bytes));
        let version = version_of(&reader, key)?;
        let (concrete_type, values) = match reader.object_identity_with_budget(
            MAIN_WORLD,
            key.object_type.as_str(),
            &key.key,
            &mut budget,
        )? {
            crate::reactive::BudgetedIdentityRead::Found { object_type, .. } => {
                (Some(ObjectTypeName(object_type)), Some(BTreeMap::new()))
            }
            crate::reactive::BudgetedIdentityRead::Missing => (None, None),
            crate::reactive::BudgetedIdentityRead::Exhausted => return Ok(None),
        };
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
        let (reader, mut budget) = (self.store.read(), single_read_budget(max_bytes));
        Ok(budgeted_to_bounded(
            version_of(&reader, key)?,
            reader.object_properties_with_budget(
                MAIN_WORLD,
                key.object_type.as_str(),
                &key.key,
                properties,
                &mut budget,
            )?,
        ))
    }

    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, CellError> {
        let (reader, mut budget) = (self.store.read(), single_read_budget(max_bytes));
        Ok(budgeted_to_bounded(
            version_of(&reader, key)?,
            reader.object_with_budget(
                MAIN_WORLD,
                key.object_type.as_str(),
                &key.key,
                &mut budget,
            )?,
        ))
    }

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
        link_state(&self.store.read(), key)
    }
    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, CellError> {
        predicate_objects(
            &self.store.read(),
            predicate,
            max_members.saturating_add(1),
            max_bytes,
        )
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
        let mut limits = norn_ir::ResourceLimitProfile::norn_limits_v1().slice;
        limits.max_records = u32::try_from(max_targets).unwrap_or(u32::MAX);
        limits.max_canonical_bytes = max_key_bytes;
        load_link_targets(
            &self.store.read(),
            source,
            source.object_type.as_str(),
            link,
            limits,
        )
    }
    fn read_link_sources(
        &self,
        target: &FactKey,
        held: (&ObjectTypeName, &str),
        max_sources: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
        let limits = (max_sources, max_key_bytes);
        crate::link_guard::link_sources(&self.store.read(), target, held, limits)
    }
    fn fact_property_markings(
        &self,
        key: &FactKey,
        version: FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<std::collections::BTreeSet<String>>, CellError> {
        crate::link_lineage::fact_property_markings(&self.store.read(), key, version, properties)
    }
    fn link_markings(&self, key: &LinkKey) -> Result<LinkMarkingsLookup, CellError> {
        crate::link_lineage::link_markings_for_key(&self.store.read(), key)
            .map(|m| m.map_or(LinkMarkingsLookup::Unavailable, LinkMarkingsLookup::Known))
    }
    fn stores_link_markings(&self, key: &LinkKey) -> Result<bool, CellError> {
        self.store.read().stores_link_markings(
            MAIN_WORLD,
            key.source.object_type.as_str(),
            &key.link,
        )
    }
    fn refuses_for_good(&self, error: &CellError) -> bool {
        error.refuses_for_good()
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
        self.commit_action_with_proofs(
            commit,
            None,
            Some(&proof),
            quantity.map(|(r, k)| (r, k, norn_kernel::QuantityFenceMode::Explicit)),
            Publication::Standard,
        )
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
        self.commit_action_with_proofs(
            commit,
            Some(proof),
            references.as_ref(),
            quantity.map(|(r, k)| (r, k, norn_kernel::QuantityFenceMode::Explicit)),
            Publication::Standard,
        )
    }
    fn commit_action_with_quantity_mode(
        &mut self,
        commit: CellCommit<E, C, I>,
        stamp: Option<norn_kernel::CreatorStampProof>,
        references: Option<norn_kernel::action_commit::ActionReferenceReads>,
        quantity: Option<(
            &norn_ir::quantity_ledger::QuantityRequest,
            &str,
            norn_kernel::QuantityFenceMode,
        )>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_action_with_proofs(
            commit,
            stamp,
            references.as_ref(),
            quantity,
            Publication::Standard,
        )
    }
    fn commit_v2(
        &mut self,
        commit: CellCommit<E, C, I>,
        admitted: &norn_kernel::action_commit::v2_commit::V2Admitted,
        stamp: Option<norn_kernel::CreatorStampProof>,
        references: Option<norn_kernel::action_commit::ActionReferenceReads>,
        quantity: Option<(
            &norn_ir::quantity_ledger::QuantityRequest,
            &str,
            norn_kernel::QuantityFenceMode,
        )>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_action_with_proofs(
            commit,
            stamp,
            references.as_ref(),
            quantity,
            Publication::V2(admitted),
        )
    }
    fn commit_v2_owned_rows(
        &mut self,
        commit: CellCommit<E, C, I>,
        admitted: &norn_kernel::action_commit::v2_commit::V2Admitted,
        references: Option<norn_kernel::action_commit::ActionReferenceReads>,
        proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        if references.as_ref().is_some_and(|p| !p.validates(&commit)) {
            return Err(CommitError::ObservationAuthorization);
        }
        let quantity = proof.quantity().map(|(r, k)| (r.clone(), k.to_owned()));
        let mut opts = CommitOptions::for_owned_rows(proof, quantity.as_ref());
        opts.apply_reference_proof(references.as_ref(), self.store.model());
        opts.admission = Publication::V2(admitted);
        self.commit_admitted(commit, opts)
    }
    fn commit_owned_rows(
        &mut self,
        commit: CellCommit<E, C, I>,
        proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let quantity = proof.quantity().map(|(r, k)| (r.clone(), k.to_owned()));
        self.commit_admitted(
            commit,
            CommitOptions::for_owned_rows(proof, quantity.as_ref()),
        )
    }

    fn perform(&mut self) -> Result<Option<Performed<I>>, CellError> {
        match self.claim_perform()? {
            ClaimOutcome::Empty | ClaimOutcome::HeadFenced { .. } => Ok(None),
            ClaimOutcome::Recorded { performed, .. } => Ok(Some(performed)),
            ClaimOutcome::Fresh(cmd) => {
                let input = (self.responder)(&cmd);
                self.complete_perform(&cmd, input)
            }
            ClaimOutcome::OutcomeUnknown(cmd) => Err(CellError::PerformOutcomeUnknown {
                command_id: cmd.id.0,
                generation: cmd.generation.0,
            }),
        }
    }
    fn observe(&mut self) -> Result<Option<Observed<I>>, CellError> {
        self.store
            .read()
            .pending_observations()?
            .into_iter()
            .next()
            .map(|p| from_runtime(&p.observed))
            .transpose()
    }
    fn clock(&mut self) -> Result<Option<DueTimer<I>>, CellError> {
        self.store
            .read()
            .due_timer(self.now.as_millis())?
            .map(|p| due_timer(&p))
            .transpose()
    }
    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), CellError> {
        const MAX_PUBLISHED_RECEIPTS: usize = 4_096;
        if self.published.len() >= MAX_PUBLISHED_RECEIPTS {
            let drain = self.published.len() / 2;
            self.published.drain(..drain);
        }
        self.published.push(receipt.clone());
        Ok(())
    }
}

pub(super) fn due_timer<I: DeserializeOwned>(
    pending: &crate::read::PendingTimer,
) -> Result<DueTimer<I>, CellError> {
    Ok(DueTimer {
        timer: from_runtime(&pending.timer.timer)?,
        incarnation: LedgerSeq(pending.commit_seq),
    })
}
