#![doc = " One already-opened tenant cell shared by authorized transport adapters."]
mod definition_cache;
use definition_cache::{CachedCatalog, CachedViewResults, CachedViews};
mod install_backfill;
mod pack_seal;
use crate::{
    authz::{Authorizer, DenyAll, ReadCapability, ReadRequest, bind_result_authz, read_denied},
    kernel_set::Serving,
    refusal::Refusal,
    scope::{CellScope, ScopeQuery},
};
use norn_cell::{
    CellError, HostStore, InstalledDefinitionInput, InstalledDefinitionSet, Model,
    engine::SqlEngine,
};
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::{Command, FactEvent, Observed};
pub use pack_seal::{
    HYBRID_SEAL_FORMAT, ML_DSA_65_PUBLIC_KEY_BYTES, ML_DSA_65_SIGNATURE_BYTES, PackSeal,
};
use std::{
    ops::{Deref, DerefMut},
    sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, atomic::Ordering},
};
pub(crate) type ActionCell<E> = norn_cell::SqliteCell<FactEvent, RuntimeObject, RuntimeObject, E>;
#[doc = " A single tenant's cell and definition epoch. Unconfigured authorization denies."]
pub struct DevHost<E: SqlEngine> {
    pub(crate) scope: CellScope,
    pub(crate) authorizer: Arc<dyn Authorizer>,
    pack_seal: Option<PackSeal>,
    definitions: RwLock<()>,
    pub(crate) cell: Mutex<Option<ActionCell<E>>>,
    #[doc = " Requests waiting for [`Self::cell`]; a load yields to them between"]
    #[doc = " its commits (INGEST-YIELD-1)."]
    waiting: std::sync::atomic::AtomicUsize,
    reads: RwLock<()>,
    pseudonyms: Option<crate::privacy::PseudonymKey>,
    #[doc = " Catalog of declared markings, keyed by receipt and foreign-write revision."]
    markings: Mutex<Option<CachedCatalog>>,
    #[doc = " Parsed `Norn.view` index keyed by active definitions identity and"]
    #[doc = " foreign-write revision. A model install clears the cache."]
    views: Mutex<Option<CachedViews>>,
    #[doc = " Bounded cache of answered `Norn.view` rows keyed by definitions"]
    #[doc = " identity, database revision, clearance, limit, and visible row keys."]
    view_results: Mutex<CachedViewResults>,
    #[doc = " Shared immutable compiled pack attached for the cell's active revision."]
    compiled_pack: RwLock<Option<Arc<crate::pack_registry::CompiledPack>>>,
    scenario: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) hosted_v2: std::sync::Mutex<crate::actions::v2::Mount>,
}

#[doc = " A read in progress ([`DevHost::reading`]): no load commits until it ends."]
pub struct Reading<'a> {
    _pinned: Option<std::sync::RwLockReadGuard<'a, ()>>,
}

std::thread_local! {
    #[doc = " Reads in progress on this thread. A load the same request starts (a"]
    #[doc = " read-triggered sync) never waits for its own read."]
    static READING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        READING.with(|reading| reading.set(reading.get().saturating_sub(1)));
    }
}

#[doc = " The locked cell, present whenever a guard exists."]
pub(crate) struct CellGuard<'a, E: SqlEngine>(MutexGuard<'a, Option<ActionCell<E>>>);

impl<E: SqlEngine> Deref for CellGuard<'_, E> {
    type Target = ActionCell<E>;
    fn deref(&self) -> &ActionCell<E> {
        self.0
            .as_ref()
            .unwrap_or_else(|| unreachable!("a cell guard always holds the cell"))
    }
}

impl<E: SqlEngine> DerefMut for CellGuard<'_, E> {
    fn deref_mut(&mut self) -> &mut ActionCell<E> {
        self.0
            .as_mut()
            .unwrap_or_else(|| unreachable!("a cell guard always holds the cell"))
    }
}

#[doc = " Whether a cell's model declares the kernel's action types: a provisioned"]
#[doc = " tenant cell (and `norn dev`) serves governed actions and reopens under"]
#[doc = " [`crate::kernel_set::serving_model`]; a cell this build seeds itself"]
#[doc = " reopens under the bare [`crate::kernel_set::kernel_model`]."]
#[must_use]
pub fn serves_actions(model: &Model) -> Serving {
    Serving::of(model)
}

#[doc = " The model a restarted host rebuilds for `canonical_set` (HOST-REOPEN-1):"]
#[doc = " the serving model for a cell that serves actions, else the bare model."]
#[doc = " # Errors"]
#[doc = " `host.error` when the set cannot be read or projected."]
pub fn reopen_model(canonical_set: &str, serving: Serving) -> Result<Model, Refusal> {
    let artifacts = crate::kernel_set::retained_artifacts(canonical_set).map_err(Refusal::host)?;
    if serving.serves_actions() {
        crate::kernel_set::serving_model_keeping(&artifacts, serving).map_err(Refusal::host)
    } else {
        crate::kernel_set::kernel_model(&artifacts)
            .map_err(|refusal| Refusal::host(format!("{refusal:?}")))
    }
}

#[doc = " DEFS-REOPEN-1: a revision installs only under the model a restarted host"]
#[doc = " rebuilds from its retained set ([`reopen_model`]); anything else would"]
#[doc = " commit a layout the next open refuses. Every path that installs a model"]
#[doc = " (definitions, flows, uploads, provisioning) checks it here, before"]
#[doc = " anything is written."]
#[doc = " # Errors"]
#[doc = " `host.error` when the candidate's model or layout differs from the"]
#[doc = " reopen model of `canonical_set`, or the set cannot be read."]
pub fn check_reopens(
    candidate_model: &Model,
    canonical_set: &str,
    serving: Serving,
) -> Result<(), Refusal> {
    let reopened = reopen_model(canonical_set, serving)?;
    if reopened.model_hash() != candidate_model.model_hash()
        || reopened.ddl_hash() != candidate_model.ddl_hash()
    {
        return Err(Refusal::host(format!(
            "the candidate model is not the one the cell reopens under (model {} for {}, layout {} for {})",
            candidate_model.model_hash(),
            reopened.model_hash(),
            candidate_model.ddl_hash(),
            reopened.ddl_hash()
        )));
    }
    Ok(())
}

#[doc = " A load's work budget (INGEST-BATCH-1), in milliseconds of this host's"]
#[doc = " measured cost: a captured row, and a commit the cell attempts."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkBudget {
    #[doc = " The cost of capturing one row."]
    pub row_ms: u64,
    #[doc = " The cost of one commit attempt."]
    pub commit_ms: u64,
    #[doc = " The most work one load may take."]
    pub total_ms: u64,
}

#[doc = " What a load within a budget did ([`DevHost::ingest_within`])."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestReport {
    #[doc = " One outcome per reported row (`rows[..next]`, or every row), in row"]
    #[doc = " order."]
    pub outcomes: Vec<Ingested>,
    #[doc = " Where the caller resumes (`rows[next..]`), when the budget stopped"]
    #[doc = " the load; `None` when every row is reported."]
    pub next: Option<usize>,
    #[doc = " The OBS-PAGE-1 pages completed."]
    pub pages: usize,
    #[doc = " The commits the cell attempted."]
    pub commits: usize,
    #[doc = " The work charged, in the budget's milliseconds."]
    pub work_ms: u64,
}

impl IngestReport {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            outcomes: Vec::with_capacity(capacity),
            next: None,
            pages: 0,
            commits: 0,
            work_ms: 0,
        }
    }

    fn charge(&mut self, commit_ms: u64) {
        self.commits = self.commits.saturating_add(1);
        self.work_ms = self.work_ms.saturating_add(commit_ms);
    }
}

#[doc = " What one captured source row came to."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingested {
    #[doc = " The inbox id the cell captured the row under."]
    pub observation_id: String,
    #[doc = " What processing did."]
    pub outcome: norn_cell::MappingOutcome,
}
impl<E: SqlEngine> DevHost<E> {
    #[doc = " Bind an opened store before publishing any read service."]
    #[doc = " The outside-world responder belongs to trusted bootstrap, never a read request."]
    #[doc = " # Errors"]
    #[doc = " Blank scope or a store bound to a different tenant refuses."]
    pub fn from_store(
        store: HostStore<E>,
        scope: CellScope,
        responder: impl FnMut(&Command<RuntimeObject>) -> RuntimeObject + Send + 'static,
    ) -> Result<Self, Refusal> {
        scope.admit(Some(&scope.org_id), Some(&scope.environment_id))?;
        let scenario = store.fork_pin().is_some();
        let authorizer: Arc<dyn Authorizer> = Arc::new(DenyAll);
        let mut cell = ActionCell::new(store, scope.key(), responder).map_err(Refusal::host)?;
        bind_result_authz(&mut cell, &scope, &authorizer);
        Ok(Self {
            scope,
            authorizer,
            pack_seal: None,
            definitions: RwLock::new(()),
            cell: Mutex::new(Some(cell)),
            waiting: std::sync::atomic::AtomicUsize::new(0),
            reads: RwLock::new(()),
            pseudonyms: None,
            markings: Mutex::new(None),
            views: Mutex::new(None),
            view_results: Mutex::new(CachedViewResults::default()),
            compiled_pack: RwLock::new(None),
            scenario,
            #[cfg(not(target_arch = "wasm32"))]
            hosted_v2: std::sync::Mutex::default(),
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn mount_v2(&self, hosted: crate::actions::v2::HostedCell) -> bool {
        self.hosted_v2
            .lock()
            .map(|mut mount| mount.pin(hosted))
            .is_ok()
    }

    #[must_use]
    pub const fn is_scenario(&self) -> bool {
        self.scenario
    }

    #[doc = " Attach a shared content-addressed [`CompiledPack`](crate::pack_registry::CompiledPack)"]
    #[doc = " for the cell's active definitions revision."]
    #[must_use]
    pub(crate) fn with_compiled_pack(self, pack: Arc<crate::pack_registry::CompiledPack>) -> Self {
        self.set_compiled_pack(Some(pack));
        self
    }

    pub(crate) fn set_compiled_pack(&self, pack: Option<Arc<crate::pack_registry::CompiledPack>>) {
        match self.compiled_pack.write() {
            Ok(mut guard) => *guard = pack,
            Err(poisoned) => *poisoned.into_inner() = pack,
        }
    }

    pub(crate) fn compiled_pack_for_receipt(
        &self,
        receipt_sha256: &str,
    ) -> Option<Arc<crate::pack_registry::CompiledPack>> {
        let guard = self.compiled_pack.read().ok()?;
        guard
            .as_ref()
            .filter(|pack| pack.receipt_sha256() == receipt_sha256)
            .map(Arc::clone)
    }

    #[doc = " Clear tenant-private transient caches and ask the underlying SQLite"]
    #[doc = " engine to release free pages (`PRAGMA shrink_memory`)."]
    pub(crate) fn shrink_memory(&self) {
        match self.markings.lock() {
            Ok(mut cached) => *cached = None,
            Err(poisoned) => *poisoned.into_inner() = None,
        }
        match self.views.lock() {
            Ok(mut cached) => *cached = None,
            Err(poisoned) => *poisoned.into_inner() = None,
        }
        match self.view_results.lock() {
            Ok(mut cached) => cached.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
        #[cfg(not(target_arch = "wasm32"))]
        match self.hosted_v2.lock() {
            Ok(mut mount) => mount.invalidate_derived(),
            Err(poisoned) => poisoned.into_inner().invalidate_derived(),
        }
        if let Ok(cell) = self.cell() {
            cell.owner().shrink_memory();
        }
    }

    #[doc = " Supply the trusted server policy before sharing this host."]
    #[must_use]
    pub fn with_authorizer(mut self, authorizer: impl Authorizer + 'static) -> Self {
        self.rebind_authorizer(Arc::new(authorizer));
        self
    }

    #[doc = " What this host's open cell serves."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The cell is fenced or its lock is poisoned."]
    pub fn serving(&self) -> Result<Serving, Refusal> {
        Ok(Serving::of(self.cell()?.owner().model()))
    }
    #[doc = " Key this cell's pseudonyms with `secret` (the host's lineage key);"]
    #[doc = " a secret shorter than 32 bytes keys none, and pseudonyms redact."]
    #[must_use]
    pub fn with_pseudonym_secret(mut self, secret: Option<&[u8]>) -> Self {
        self.pseudonyms =
            secret.and_then(|secret| crate::privacy::PseudonymKey::derive(secret, &self.scope));
        self
    }
    #[doc = " Key this cell's pseudonyms with `secret` in place; see"]
    #[doc = " [`Self::with_pseudonym_secret`]."]
    pub fn set_pseudonym_secret(&mut self, secret: Option<&[u8]>) {
        self.pseudonyms =
            secret.and_then(|secret| crate::privacy::PseudonymKey::derive(secret, &self.scope));
    }
    #[doc = " Whether this cell's pseudonyms are keyed."]
    #[must_use]
    pub const fn has_pseudonym_key(&self) -> bool {
        self.pseudonyms.is_some()
    }
    pub(crate) const fn pseudonym_key(&self) -> Option<&crate::privacy::PseudonymKey> {
        self.pseudonyms.as_ref()
    }
    #[doc = " PRIVACY-2: the trusted policy's `norn.reveal` decision."]
    pub(crate) fn reveals(&self, actor: &str, marking_id: &str) -> bool {
        self.authorizer.reveal(actor, marking_id)
    }
    #[doc = " Physical scope, never taken from client claims."]
    #[must_use]
    pub const fn scope(&self) -> &CellScope {
        &self.scope
    }
    #[doc = " The cell's verified ledger head: what a host conformance run compares"]
    #[doc = " across runtimes. Never a request route; the trusted host asks it."]
    #[doc = " # Errors"]
    #[doc = " The cell is unavailable or its ledger does not verify."]
    pub fn verified_head(&self) -> Result<norn_cell::LedgerHead, Refusal> {
        self.cell()?.owner().verified_head().map_err(Refusal::host)
    }
    #[doc = " Hold the epoch through authorization and projection."]
    #[doc = " # Errors"]
    #[doc = " Poisoned synchronization refuses closed."]
    pub fn definition_read(&self) -> Result<RwLockReadGuard<'_, ()>, Refusal> {
        self.definitions.read().map_err(Refusal::host)
    }
    #[doc = " Hold the epoch exclusively while a definition install commits."]
    #[doc = " # Errors"]
    #[doc = " Poisoned synchronization refuses closed."]
    pub fn definition_write(&self) -> Result<std::sync::RwLockWriteGuard<'_, ()>, Refusal> {
        self.definitions.write().map_err(Refusal::host)
    }
    #[doc = " HOST-READ-1: authorize and check explicit scope before opening storage."]
    #[doc = " # Errors"]
    #[doc = " Every policy or scope failure has the same opaque 403 document."]
    pub fn read_access(
        &self,
        scope: &ScopeQuery,
        request: &ReadRequest<'_>,
    ) -> Result<RwLockReadGuard<'_, ()>, Refusal> {
        let epoch = self.definition_read();
        let allowed = self.read_permitted(request);
        let scoped = self
            .scope
            .admit(scope.org_id.as_deref(), scope.environment_id.as_deref());
        if !allowed || scoped.is_err() {
            return Err(read_denied());
        }
        epoch
    }
    pub(crate) fn read_permitted(&self, request: &ReadRequest<'_>) -> bool {
        let physical = self.scope.authz_key();
        let access = request.access;
        let matches = access.scope() == Some(&physical)
            && access.resource().scope == physical
            && (request.capability != ReadCapability::Population
                || access.action_id() == "norn.read");
        let bound = access.clone().with_physical_scope(physical);
        let allowed = self
            .authorizer
            .read(&ReadRequest {
                capability: request.capability,
                access: &bound,
            })
            .is_ok();
        matches && allowed
    }
    pub(crate) fn cell(&self) -> Result<CellGuard<'_, E>, Refusal> {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let guard = self.cell.lock();
        self.waiting.fetch_sub(1, Ordering::AcqRel);
        let guard = guard.map_err(Refusal::host)?;
        let cell = guard
            .as_ref()
            .ok_or_else(|| Refusal::host("the cell is unavailable"))?;
        Refusal::check_scrub(cell.owner().scrub_status())?;
        Ok(CellGuard(guard))
    }

    #[doc = " Capture source rows and map them through the cell's own mapping path,"]
    #[doc = " under the definition epoch, in OBS-PAGE-1 pages ([`page_count`]): rows with"]
    #[doc = " the same [`MappingInput`](norn_cell::mapping_bundle::MappingInput),"]
    #[doc = " split at [`PAGE_ROWS`] and before a repeated source record, are"]
    #[doc = " captured by `inject_mapping_page` and committed by"]
    #[doc = " `process_mapping_page`. A page over the cell's byte bound is delivered"]
    #[doc = " as two halves, and a page the cell refuses because it would capture a"]
    #[doc = " dispute after a record it commits (OBS-LINK-DISPUTE-1) as one page per"]
    #[doc = " record; each smaller page is captured and committed before the next"]
    #[doc = " is captured. The trusted host's sync calls this; no caller"]
    #[doc = " supplies facts, and a refused row stays in the inbox as quarantined"]
    #[doc = " evidence with its reasons. Rows already captured are captured once."]
    #[doc = " Returns one outcome per row, in row order."]
    #[doc = ""]
    #[doc = " INGEST-YIELD-1: the cell is locked one commit at a time (a page's"]
    #[doc = " capture, each run's commit, each per-record fallback commit), never for"]
    #[doc = " a whole page or batch, and each commit waits for reads in flight, so a"]
    #[doc = " read waits for at most one commit and sees one snapshot."]
    #[doc = " # Errors"]
    #[doc = " A page the cell cannot capture (framing or pins it refuses), or a"]
    #[doc = " store failure; pages before it stay captured and processed."]
    pub fn ingest(
        &self,
        rows: &[(
            Observed<RuntimeValue>,
            norn_cell::mapping_bundle::MappingInput,
        )],
    ) -> Result<Vec<Ingested>, Refusal> {
        self.ingest_within(rows, None).map(|report| report.outcomes)
    }

    #[doc = " [`Self::ingest`] within a work `budget` (INGEST-BATCH-1): every row"]
    #[doc = " captured and every commit the cell actually attempts (a page run, a"]
    #[doc = " per-record fallback, a page's own consumption) is charged. When the"]
    #[doc = " next commit would pass the budget the load stops, after at least one"]
    #[doc = " commit, at the first row of its page that no run it attempted holds"]
    #[doc = " (the page's start when it attempted none there), and reports only the"]
    #[doc = " rows before that point; [`IngestReport::next`] is where the caller"]
    #[doc = " resumes. Resuming with `rows[next..]` frames the rest in batch order,"]
    #[doc = " so runs this load already refused are not attempted again (their"]
    #[doc = " quarantined members stay pending as evidence) and every continuation"]
    #[doc = " makes progress; captured runs are found again, runs that"]
    #[doc = " committed are consumed and commit nothing, and no row is lost or"]
    #[doc = " reported twice. A run whose own consumption commit does not fit"]
    #[doc = " resumes from its first member, and a row of it that landed before the"]
    #[doc = " stop answers `AlreadyLanded` in the resumed call."]
    #[doc = " # Errors"]
    #[doc = " As [`Self::ingest`]."]
    pub fn ingest_within(
        &self,
        rows: &[(
            Observed<RuntimeValue>,
            norn_cell::mapping_bundle::MappingInput,
        )],
        budget: Option<WorkBudget>,
    ) -> Result<IngestReport, Refusal> {
        let _epoch = self.definition_read()?;
        let independent = budget.is_none() && groupable(rows) && self.independent_inputs(rows)?;
        let mut framed: std::collections::VecDeque<Page<'_>> = pages(rows, independent).into();
        let mut report = IngestReport::with_capacity(rows.len());
        let mut out: Vec<(usize, Ingested)> = Vec::with_capacity(rows.len());
        let mut committed = false;
        let spent = |work: u64, more: u64| {
            budget.is_some_and(|budget| work.saturating_add(more) > budget.total_ms)
        };
        let commit_ms = budget.map_or(0, |budget| budget.commit_ms);
        while let Some((input, page)) = framed.pop_front() {
            let first = page.first().map_or(0, |(at, _)| *at);
            let row_ms = budget.map_or(0, |budget| {
                budget
                    .row_ms
                    .saturating_mul(u64::try_from(page.len()).unwrap_or(u64::MAX))
            });
            if committed && spent(report.work_ms, row_ms.saturating_add(commit_ms)) {
                report.next = Some(first);
                break;
            }
            let Some(captured) = self.capture_page(input, page.clone(), &mut framed)? else {
                continue;
            };
            report.work_ms = report.work_ms.saturating_add(row_ms);
            let norn_cell::mapping_page::CapturedPage {
                pages: captured,
                records,
            } = captured;
            let mut cursor = 0_usize;
            let mut locate = |id: &str| member_position(&records, &mut cursor, id);
            let mut settled = 0_usize;
            let mut stop: Option<usize> = None;
            let mut outcomes = std::collections::BTreeMap::new();
            'runs: for (page_id, _new) in &captured {
                if committed && spent(report.work_ms, commit_ms) {
                    stop = Some(settled);
                    break;
                }
                let attempt = self.observing(|cell| cell.try_mapping_page(page_id))?;
                let members = match attempt {
                    norn_cell::mapping_page::PageAttempt::Consumed => continue,
                    norn_cell::mapping_page::PageAttempt::Landed(landed) => {
                        if let Some(at) = landed.iter().filter_map(|(id, _)| locate(id)).max() {
                            settled = settled.max(at.saturating_add(1));
                        }
                        outcomes.extend(landed);
                        Vec::new()
                    }
                    norn_cell::mapping_page::PageAttempt::Refused(members) => members,
                };
                report.charge(commit_ms);
                committed = true;
                if members.is_empty() {
                    continue;
                }
                let positions: Vec<Option<usize>> = members.iter().map(|id| locate(id)).collect();
                let mut finishes = true;
                for (member, at) in members.iter().zip(&positions) {
                    if spent(report.work_ms, commit_ms) {
                        stop = Some(at.unwrap_or(settled));
                        break 'runs;
                    }
                    let outcome = self.observing(|cell| cell.process_mapping_outcome(member))?;
                    report.charge(commit_ms);
                    finishes &= !matches!(outcome, norn_cell::MappingOutcome::Quarantined(_));
                    if let Some(at) = at {
                        settled = settled.max(at.saturating_add(1));
                    }
                    outcomes.insert(member.clone(), outcome);
                }
                if finishes && spent(report.work_ms, commit_ms) {
                    stop = Some(positions.first().copied().flatten().unwrap_or(settled));
                    break;
                }
                if self.observing(|cell| cell.finish_mapping_page(page_id))? {
                    report.charge(commit_ms);
                }
            }
            let reported = stop.unwrap_or(page.len()).min(page.len());
            let rows = page.iter().map(|(at, _)| *at).zip(records).take(reported);
            out.extend(self.answer_page(rows, outcomes, &mut report, commit_ms)?);
            if stop.is_some() {
                report.next = Some(page.get(reported).map_or(first, |(at, _)| *at));
                break;
            }
            report.pages = report.pages.saturating_add(1);
        }
        out.sort_by_key(|(at, _)| *at);
        report.outcomes = out.into_iter().map(|(_, ingested)| ingested).collect();
        Ok(report)
    }

    #[doc = " The answers of a page's reported rows, at their batch positions: each"]
    #[doc = " member this load consumed has its outcome; any other record (refused"]
    #[doc = " by the mapping, a conflict or identity finding, or a row consumed"]
    #[doc = " before) answers as it does one by one."]
    fn answer_page(
        &self,
        rows: impl Iterator<Item = (usize, String)>,
        mut outcomes: std::collections::BTreeMap<String, norn_cell::MappingOutcome>,
        report: &mut IngestReport,
        commit_ms: u64,
    ) -> Result<Vec<(usize, Ingested)>, Refusal> {
        let mut answers = Vec::new();
        for (at, id) in rows {
            let outcome = if let Some(outcome) = outcomes.remove(&id) {
                outcome
            } else {
                let outcome = self.observing(|cell| cell.process_mapping_outcome(&id))?;
                if outcome == norn_cell::MappingOutcome::Landed {
                    report.charge(commit_ms);
                }
                outcome
            };
            answers.push((
                at,
                Ingested {
                    observation_id: id,
                    outcome,
                },
            ));
        }
        Ok(answers)
    }

    #[doc = " Capture one framed page; `None` when the cell captured nothing and"]
    #[doc = " the page went back to the front of `framed` as smaller pages, each"]
    #[doc = " captured and committed before the next is captured: two halves of a"]
    #[doc = " page over the cell's byte bound, or one page per record of a page"]
    #[doc = " that would capture a dispute after a record it commits"]
    #[doc = " (OBS-LINK-DISPUTE-1), which is the one-by-one path itself."]
    fn capture_page<'a>(
        &self,
        input: &'a norn_cell::mapping_bundle::MappingInput,
        mut page: Vec<(usize, &'a Observed<RuntimeValue>)>,
        framed: &mut std::collections::VecDeque<Page<'a>>,
    ) -> Result<Option<norn_cell::mapping_page::CapturedPage>, Refusal> {
        let delivered: Vec<Observed<RuntimeValue>> =
            page.iter().map(|(_, raw)| (*raw).clone()).collect();
        match self.observing_raw(|cell| cell.inject_mapping_page(&delivered, input))? {
            Ok(captured) => Ok(Some(captured)),
            Err(CellError::OutOfRange("mapping page bytes")) if page.len() > 1 => {
                let rest = page.split_off(page.len() / 2);
                framed.push_front((input, rest));
                framed.push_front((input, page));
                Ok(None)
            }
            Err(CellError::MappingPageSpansDispute) if page.len() > 1 => {
                for row in page.into_iter().rev() {
                    framed.push_front((input, vec![row]));
                }
                Ok(None)
            }
            Err(error) => Err(Refusal::host(error)),
        }
    }

    #[doc = " INGEST-GROUP-1: whether every two mapping inputs of the batch are"]
    #[doc = " independent ([`norn_cell::mapping_bundle::MappingFootprint`]); `false`"]
    #[doc = " when any footprint cannot be proven."]
    fn independent_inputs(
        &self,
        rows: &[(
            Observed<RuntimeValue>,
            norn_cell::mapping_bundle::MappingInput,
        )],
    ) -> Result<bool, Refusal> {
        let mut inputs: Vec<&norn_cell::mapping_bundle::MappingInput> = Vec::new();
        for (_, input) in rows {
            if !inputs.contains(&input) {
                inputs.push(input);
            }
        }
        if inputs.len() < 2 {
            return Ok(true);
        }
        let footprints = self.observing_raw(|cell| {
            inputs
                .iter()
                .map(|input| cell.owner().read().mapping_footprint(input))
                .collect::<Result<Vec<_>, _>>()
        })?;
        let Ok(footprints) = footprints else {
            return Ok(false);
        };
        Ok(footprints.iter().enumerate().all(|(at, footprint)| {
            footprints
                .iter()
                .skip(at.saturating_add(1))
                .all(|other| footprint.independent(other))
        }))
    }

    #[doc = " One step of a load under the observation profile, holding the cell"]
    #[doc = " for exactly that step (INGEST-YIELD-1): requests already waiting for"]
    #[doc = " the cell go first (for at most [`YIELD_BOUND`]), and the step waits"]
    #[doc = " for reads in flight."]
    fn observing<T>(
        &self,
        step: impl FnOnce(&mut ActionCell<E>) -> Result<T, CellError>,
    ) -> Result<T, Refusal> {
        self.observing_raw(step)?.map_err(Refusal::host)
    }

    fn observing_raw<T>(&self, step: impl FnOnce(&mut ActionCell<E>) -> T) -> Result<T, Refusal> {
        self.let_waiting_requests_in();
        let _pinned = if READING.with(std::cell::Cell::get) > 0 {
            None
        } else {
            Some(self.reads.write().map_err(Refusal::host)?)
        };
        let mut slot = self.cell.lock().map_err(Refusal::host)?;
        let cell = slot
            .as_mut()
            .ok_or_else(|| Refusal::host("the cell is unavailable"))?;
        Ok(step(cell))
    }

    #[doc = " Pin a read to one snapshot until the guard drops (INGEST-YIELD-1): a"]
    #[doc = " read takes the cell more than once (a page assembled in batches, its"]
    #[doc = " markings, its findings), and no load commit lands between those steps,"]
    #[doc = " so the read never refuses `object.snapshot_moved` because of a load."]
    #[must_use]
    pub fn reading(&self) -> Reading<'_> {
        let pinned = if READING.with(std::cell::Cell::get) > 0 {
            None
        } else {
            self.reads.read().ok()
        };
        READING.with(|reading| reading.set(reading.get().saturating_add(1)));
        Reading { _pinned: pinned }
    }

    #[doc = " Yield the cell to requests already waiting for it (INGEST-YIELD-1),"]
    #[doc = " for at most [`YIELD_BOUND`], so a load never starves them and they"]
    #[doc = " never stall it."]
    fn let_waiting_requests_in(&self) {
        let started = std::time::Instant::now();
        while self.waiting.load(std::sync::atomic::Ordering::Acquire) > 0
            && started.elapsed() < YIELD_BOUND
        {
            std::thread::yield_now();
        }
    }

    #[doc = " Install `added` over the active definitions as the next governed"]
    #[doc = " version: an artifact of the same id is replaced, the whole set is"]
    #[doc = " re-admitted on the cell's own base, and the model is the one the cell"]
    #[doc = " reopens under (HOST-REOPEN-1, checked by [`Self::install_definitions`])."]
    #[doc = " The trusted host calls this (generated upload types, the cell's own"]
    #[doc = " packs); no route supplies artifacts to it."]
    #[doc = " # Errors"]
    #[doc = " No active definitions, the checker's refusal (its findings), or the"]
    #[doc = " install's refusal."]
    pub fn install_artifacts(
        &self,
        added: &[norn_ir::ArtifactEnvelope],
        installed_at: u64,
    ) -> Result<u64, String> {
        let active = self
            .active_definitions()
            .map_err(|r| r.message)?
            .ok_or("the cell has no definitions to extend")?;
        let admitted = crate::kernel_set::admit_over(
            &active.canonical_set,
            active.admission_receipt.as_deref(),
            added,
        )
        .map_err(|refusal| match refusal {
            crate::kernel_set::KernelRefusal::Refused(findings) => findings
                .iter()
                .map(|f| format!("{}: {}", f.code, f.message))
                .collect::<Vec<_>>()
                .join("; "),
            crate::kernel_set::KernelRefusal::Invalid(detail) => detail,
        })?;
        let installed = self
            .install_definitions_with(
                None,
                InstalledDefinitionInput {
                    canonical_set: admitted.canonical_set,
                    registry: vec![],
                    receipt_sha256: admitted.receipt_sha256,
                    admission_receipt: Some(admitted.receipt),
                    readmission: None,
                    diff: serde_json::json!({}),
                    installed_at: installed_at.max(active.installed_at),
                    layout: None,
                },
                Some(active.version),
                |_| Ok(()),
                &[],
            )
            .map_err(|r| format!("{}: {}", r.code, r.message))?;
        Ok(installed.version)
    }

    #[doc = " Whether the cell's active model declares the object type `name`."]
    #[doc = " # Errors"]
    #[doc = " Poisoned synchronization refuses closed."]
    pub fn serves_object_type(&self, name: &str) -> Result<bool, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        Ok(cell
            .owner()
            .model()
            .object_types()
            .any(|declared| declared.name.as_str() == name))
    }

    #[doc = " One artifact of the active definitions, as its JSON envelope. For the"]
    #[doc = " trusted host process (a source sync reading its connector); no route"]
    #[doc = " reaches it."]
    #[doc = " # Errors"]
    #[doc = " Poisoned synchronization or a store failure refuses closed."]
    pub fn installed_artifact(
        &self,
        artifact_id: &str,
    ) -> Result<Option<serde_json::Value>, Refusal> {
        let Some(active) = self.active_definitions()? else {
            return Ok(None);
        };
        let set: Vec<serde_json::Value> =
            serde_json::from_str(&active.canonical_set).map_err(Refusal::host)?;
        Ok(set.into_iter().find(|artifact| {
            artifact
                .get("artifactId")
                .and_then(serde_json::Value::as_str)
                == Some(artifact_id)
        }))
    }

    #[doc = " One object's current values in the main world. For the trusted host"]
    #[doc = " process (a source sync reading its own connection state); no route"]
    #[doc = " reaches it, and it grants no read to anyone."]
    #[doc = " # Errors"]
    #[doc = " Poisoned synchronization or a store failure refuses closed."]
    pub fn host_object(
        &self,
        object_type: &str,
        key: &str,
    ) -> Result<Option<RuntimeObject>, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        cell.owner()
            .read()
            .object(norn_cell::MAIN_WORLD, object_type, key)
            .map(|row| row.map(|row| row.values))
            .map_err(Refusal::host)
    }

    #[doc = " The cell model's object type names, in model order: the types a catalog"]
    #[doc = " (an agent's tool schema) may offer. Naming a type grants nothing; every"]
    #[doc = " read of it is still authorized."]
    #[doc = " # Errors"]
    #[doc = " Poisoned synchronization refuses closed."]
    pub fn object_type_names(&self) -> Result<Vec<String>, Refusal> {
        let cell = self.cell()?;
        Ok(cell
            .owner()
            .model()
            .object_types()
            .map(|object_type| object_type.name.as_str().to_owned())
            .collect())
    }

    #[doc = " The engine table schema of every object type the model holds, as a"]
    #[doc = " dataset load of it is typed by (MANIFEST-LAND-1). A schema is the"]
    #[doc = " model's, not data: no row is read, and every read is still authorized."]
    #[doc = " # Errors"]
    #[doc = " Poisoned synchronization or a type the engine cannot lower refuses."]
    pub fn analytics_tables(&self) -> Result<Vec<norn_cell::analytics::TableSchema>, Refusal> {
        self.cell()?
            .owner()
            .analytics_tables()
            .map_err(Refusal::host)
    }

    #[doc = " The current revision of the retained definition `id`, if any, read"]
    #[doc = " under the definitions read epoch. The host's own authority checks"]
    #[doc = " (`/v1/access:decide` reads a binding's `runRole`) read it here; no"]
    #[doc = " network caller does."]
    #[doc = " # Errors"]
    #[doc = " A store failure."]
    pub fn retained_definition(
        &self,
        id: &str,
    ) -> Result<Option<norn_cell::retained::RetainedDefinitionRecord>, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        cell.owner()
            .read()
            .retained_definition(id, None)
            .map_err(Refusal::host)
    }

    #[doc = " The active definitions version alone (no set is read), or `None` for"]
    #[doc = " a cell with nothing installed: cheap enough to check per request."]
    #[doc = " # Errors"]
    #[doc = " Poisoned synchronization or a store failure refuses closed."]
    pub fn active_definitions_version(&self) -> Result<Option<u64>, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        cell.owner()
            .read()
            .active_definitions_version()
            .map_err(Refusal::host)
    }

    #[doc = " The active definitions revision, read under the definition epoch, or"]
    #[doc = " `None` for a cell with nothing installed. Never writes."]
    #[doc = " # Errors"]
    #[doc = " Poisoned synchronization or a store failure refuses closed."]
    pub fn active_definitions(&self) -> Result<Option<InstalledDefinitionSet>, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        cell.owner()
            .read()
            .installed_definitions(None)
            .map_err(Refusal::host)
    }

    #[doc = " Install a checker-admitted definition set as the next revision, only"]
    #[doc = " if the active revision is still `expected_version`. The trusted host"]
    #[doc = " process calls this (`norn dev`); no network route reaches it."]
    #[doc = ""]
    #[doc = " The definition epoch is held exclusively, so no read or action sees a"]
    #[doc = " half-installed revision. A refusal leaves the active revision, its"]
    #[doc = " ledger and every object exactly as they were."]
    #[doc = " # Errors"]
    #[doc = " `defs.stale` (409) when another revision was installed since the"]
    #[doc = " caller planned; `defs.migration_refused` (409) when the candidate"]
    #[doc = " cannot carry the cell's live data; `host.error` otherwise."]
    pub fn install_definitions(
        &self,
        candidate_model: Model,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
    ) -> Result<InstalledDefinitionSet, Refusal> {
        self.install_definitions_checked(candidate_model, input, expected_version, |_| Ok(()))
    }

    #[doc = " [`Self::install_definitions`], with `check` run on the cell's store"]
    #[doc = " under the same exclusive epoch, before anything is written: what it"]
    #[doc = " reads cannot change before the install commits, and its refusal"]
    #[doc = " installs nothing."]
    #[doc = " # Errors"]
    #[doc = " `check`'s refusal, or as [`Self::install_definitions`]."]
    pub fn install_definitions_checked(
        &self,
        candidate_model: Model,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
        check: impl FnOnce(&HostStore<E>) -> Result<(), Refusal>,
    ) -> Result<InstalledDefinitionSet, Refusal> {
        self.install_definitions_with(Some(candidate_model), input, expected_version, check, &[])
    }

    #[doc = " [`Self::install_definitions`], with every `riding` retained revision"]
    #[doc = " (a pack's approvals) appended in the same store transaction: the set"]
    #[doc = " and its approvals are published together or not at all."]
    #[doc = " # Errors"]
    #[doc = " As [`Self::install_definitions`]; a retained revision that is not the"]
    #[doc = " next one of its id refuses with `defs.stale`, and installs nothing."]
    pub fn install_definitions_riding(
        &self,
        candidate_model: Model,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
        riding: &[norn_cell::retained::RetainedDefinitionChange],
    ) -> Result<InstalledDefinitionSet, Refusal> {
        self.install_definitions_with(
            Some(candidate_model),
            input,
            expected_version,
            |_| Ok(()),
            riding,
        )
    }

    pub(crate) fn install_definitions_with(
        &self,
        candidate_model: Option<Model>,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
        check: impl FnOnce(&HostStore<E>) -> Result<(), Refusal>,
        riding: &[norn_cell::retained::RetainedDefinitionChange],
    ) -> Result<InstalledDefinitionSet, Refusal> {
        self.install_with_model(
            input,
            expected_version,
            check,
            riding,
            |canonical, serving| {
                if let Some(model) = candidate_model {
                    check_reopens(&model, canonical, serving)?;
                    Ok(model)
                } else {
                    reopen_model(canonical, serving)
                }
            },
        )
    }

    #[doc = " Install a model already rebuilt from these canonical bytes during preflight."]
    pub(crate) fn install_reopened_definitions(
        &self,
        model: Model,
        input: InstalledDefinitionInput,
        expected_version: u64,
        check: impl FnOnce(&HostStore<E>) -> Result<(), Refusal>,
        riding: &[norn_cell::retained::RetainedDefinitionChange],
    ) -> Result<InstalledDefinitionSet, Refusal> {
        self.install_with_model(input, Some(expected_version), check, riding, |_, _| {
            Ok(model)
        })
    }

    fn install_with_model(
        &self,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
        check: impl FnOnce(&HostStore<E>) -> Result<(), Refusal>,
        riding: &[norn_cell::retained::RetainedDefinitionChange],
        model: impl FnOnce(&str, Serving) -> Result<Model, Refusal>,
    ) -> Result<InstalledDefinitionSet, Refusal> {
        let _epoch = self.definition_write()?;
        let mut cell = self.cell()?;
        check(cell.owner())?;
        let mut input = input;
        self.enforce_pack_seal(cell.owner(), &mut input, expected_version)?;
        let candidate_model = model(&input.canonical_set, serves_actions(cell.owner().model()))?;
        let installed = if riding.is_empty() {
            cell.install_definitions(candidate_model, input, expected_version)
        } else {
            cell.install_definitions_riding(candidate_model, &input, expected_version, riding)
        };
        let installed = installed.map_err(install_backfill::map_install_error)?;
        self.model_changed(&cell);
        Ok(installed)
    }

    #[doc = " Tell the authorizer the model changed, under the write epoch the"]
    #[doc = " caller holds, with the cell it just installed into."]
    pub(crate) fn model_changed(&self, cell: &ActionCell<E>) {
        match self.markings.lock() {
            Ok(mut cached) => *cached = None,
            Err(poisoned) => *poisoned.into_inner() = None,
        }
        match self.views.lock() {
            Ok(mut cached) => *cached = None,
            Err(poisoned) => *poisoned.into_inner() = None,
        }
        match self.view_results.lock() {
            Ok(mut cached) => cached.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
        #[cfg(not(target_arch = "wasm32"))]
        match self.hosted_v2.lock() {
            Ok(mut mount) => mount.invalidate_derived(),
            Err(poisoned) => poisoned.into_inner().invalidate_derived(),
        }
        self.set_compiled_pack(None);
        let types: Vec<norn_ir::ObjectTypeDef> =
            cell.owner().model().object_types().cloned().collect();
        self.authorizer.model_changed(&types);
    }
}

#[doc = " The most rows one OBS-PAGE-1 page carries; the cell's own bound is higher."]
#[doc = " A page is one commit, and the cell is held for it (INGEST-YIELD-1), so a"]
#[doc = " read during a load waits for at most one page. A page commit costs about"]
#[doc = " 7 to 9 ms a row on a 4-vCPU host, flat in the page size (the `ERPNext`"]
#[doc = " mapping, 50 to 1,000 rows a page), so 100 rows keep that wait under a"]
#[doc = " second at no cost in rows per second."]
pub const PAGE_ROWS: usize = 100;

#[doc = " How long a load yields the cell to waiting requests before a commit."]
const YIELD_BOUND: std::time::Duration = std::time::Duration::from_millis(250);

#[doc = " How many OBS-PAGE-1 pages [`DevHost::ingest`] frames `rows` into in"]
#[doc = " batch order (each at least one commit; the cell splits a page into more"]
#[doc = " at overlapping keys or refused rows)."]
#[must_use]
pub fn page_count(
    rows: &[(
        Observed<RuntimeValue>,
        norn_cell::mapping_bundle::MappingInput,
    )],
) -> usize {
    pages(rows, false).len()
}

#[doc = " One OBS-PAGE-1 page: its mapping input and its rows, each with its index"]
#[doc = " in the batch."]
type Page<'a> = (
    &'a norn_cell::mapping_bundle::MappingInput,
    Vec<(usize, &'a Observed<RuntimeValue>)>,
);

#[doc = " OBS-PAGE-1 framing: rows with the same mapping input, in batch order,"]
#[doc = " split at [`PAGE_ROWS`] and before a source record the page already"]
#[doc = " carries."]
#[doc = ""]
#[doc = " INGEST-GROUP-1: when the caller has proven the batch's inputs"]
#[doc = " `independent` (no canonical root both write, no link from one into the"]
#[doc = " other's writes or to a target both name), a batch that interleaves them is"]
#[doc = " grouped by mapping input first, keeping each input's rows in batch order,"]
#[doc = " so it is a few pages rather than one per run. Rows of independent inputs"]
#[doc = " commit the same way in either relative order. Grouping also needs that"]
#[doc = " no source record identity appears under two inputs ([`groupable`])."]
#[doc = " Otherwise the batch is framed in its own order, so overlapping writes"]
#[doc = " apply in batch order and the last row wins, as one by one."]
fn pages(
    rows: &[(
        Observed<RuntimeValue>,
        norn_cell::mapping_bundle::MappingInput,
    )],
    independent: bool,
) -> Vec<Page<'_>> {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    if independent && groupable(rows) {
        let mut first: Vec<&norn_cell::mapping_bundle::MappingInput> = Vec::new();
        for (_, input) in rows {
            if !first.contains(&input) {
                first.push(input);
            }
        }
        order.sort_by_key(|&at| {
            rows.get(at)
                .and_then(|(_, input)| first.iter().position(|seen| *seen == input))
                .unwrap_or(usize::MAX)
        });
    }
    let mut pages: Vec<Page<'_>> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for at in order {
        let Some((raw, input)) = rows.get(at) else {
            continue;
        };
        let identity = raw.provenance.source_id.as_str();
        let split = pages.last().is_none_or(|(current, page)| {
            *current != input || page.len() >= PAGE_ROWS || !seen.insert(identity)
        });
        if split {
            seen = std::collections::BTreeSet::from([identity]);
            pages.push((input, Vec::new()));
        }
        if let Some((_, page)) = pages.last_mut() {
            page.push((at, raw));
        }
    }
    pages
}

#[doc = " A run member's own position among a page's `records`: runs and their"]
#[doc = " members come in page order, so it is the first record with its id at or"]
#[doc = " after `cursor` (just past the previous member), never an earlier row that"]
#[doc = " repeats the id. Advances `cursor` past it."]
fn member_position(records: &[String], cursor: &mut usize, id: &str) -> Option<usize> {
    let at = records
        .get(*cursor..)?
        .iter()
        .position(|record| record == id)?
        .saturating_add(*cursor);
    *cursor = at.saturating_add(1);
    Some(at)
}

#[doc = " Whether no source record identity appears under two mapping inputs of"]
#[doc = " the batch (INGEST-GROUP-1), so grouping by input keeps every record's"]
#[doc = " rows in batch order."]
fn groupable(
    rows: &[(
        Observed<RuntimeValue>,
        norn_cell::mapping_bundle::MappingInput,
    )],
) -> bool {
    let mut inputs: std::collections::HashMap<&str, &norn_cell::mapping_bundle::MappingInput> =
        std::collections::HashMap::new();
    rows.iter().all(|(raw, input)| {
        *inputs
            .entry(raw.provenance.source_id.as_str())
            .or_insert(input)
            == input
    })
}
