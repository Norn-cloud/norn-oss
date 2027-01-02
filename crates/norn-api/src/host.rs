#[cfg(all(test, not(target_arch = "wasm32")))]
mod admission_law;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod callers_law;
mod definition_cache;
mod door;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod members_law;
use definition_cache::{CachedCatalog, CachedViewResults, CachedViews};
pub(crate) use door::{Admission, Losing, Members, SavedCallers, Standing};
mod install_backfill;
mod pack_seal;
mod reads;
mod sign_ins;
mod taken;
use crate::{
    authz::{Authorizer, DenyAll, ReadRequest, bind_result_authz, read_denied},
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
pub(crate) use reads::ReadPool;
pub use reads::Reads;
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, atomic::Ordering};
pub(crate) use taken::CellGuard;
pub(crate) type ActionCell<E> = norn_cell::SqliteCell<FactEvent, RuntimeObject, RuntimeObject, E>;
pub struct DevHost<E: SqlEngine> {
    pub(crate) scope: CellScope,
    pub(crate) authorizer: Arc<dyn Authorizer>,
    pack_seal: Option<PackSeal>,
    pub(crate) accepted_sets: crate::kernel_set::AcceptedSets,
    definitions: RwLock<()>,
    pub(crate) cell: Mutex<Option<ActionCell<E>>>,
    readers: Option<Arc<ReadPool<E>>>,
    pub(crate) waiting: std::sync::atomic::AtomicUsize,
    reads: RwLock<()>,
    pseudonyms: Option<crate::privacy::PseudonymKey>,
    markings: Mutex<Option<CachedCatalog>>,
    views: Mutex<Option<CachedViews>>,
    view_results: Mutex<CachedViewResults>,
    compiled_pack: RwLock<Option<crate::pack_registry::InstalledPack>>,
    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    pub(crate) scanned_records: u32,
    door: door::Door,
    pub(crate) timers: crate::timer_service::TimerPolicy,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) hosted_v2: std::sync::Mutex<crate::actions::v2::Mount>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) receipt_key: std::sync::OnceLock<zeroize::Zeroizing<[u8; 32]>>,
}

pub struct Reading<'a> {
    _pinned: Option<std::sync::RwLockReadGuard<'a, ()>>,
}

std::thread_local! {
    static READING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        READING.with(|reading| reading.set(reading.get().saturating_sub(1)));
    }
}

#[must_use]
pub fn serves_actions(model: &Model) -> Serving {
    Serving::of(model)
}

pub fn reopen_model(canonical_set: &str, serving: Serving) -> Result<Model, Refusal> {
    let artifacts = crate::kernel_set::retained_artifacts(canonical_set).map_err(Refusal::host)?;
    reopen_artifacts(&artifacts, serving)
}

pub(crate) fn reopen_artifacts(
    artifacts: &[norn_ir::ArtifactEnvelope],
    serving: Serving,
) -> Result<Model, Refusal> {
    if serving.serves_actions() {
        crate::kernel_set::serving_model_keeping(artifacts, serving).map_err(Refusal::host)
    } else {
        crate::kernel_set::kernel_model(artifacts)
            .map_err(|refusal| Refusal::host(format!("{refusal:?}")))
    }
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkBudget {
    pub row_ms: u64,
    pub commit_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestReport {
    pub outcomes: Vec<Ingested>,
    pub next: Option<usize>,
    pub pages: usize,
    pub commits: usize,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingested {
    pub observation_id: String,
    pub outcome: norn_cell::MappingOutcome,
}
impl<E: SqlEngine> DevHost<E> {
    pub fn from_store(
        store: HostStore<E>,
        scope: CellScope,
        responder: impl FnMut(&Command<RuntimeObject>) -> RuntimeObject + Send + 'static,
    ) -> Result<Self, Refusal> {
        scope.admit(Some(&scope.org_id), Some(&scope.environment_id))?;
        let readers = store
            .snapshots()
            .map(|source| Arc::new(ReadPool::new(source)));
        let authorizer: Arc<dyn Authorizer> = Arc::new(DenyAll);
        let mut cell = ActionCell::new(store, scope.key(), responder).map_err(Refusal::host)?;
        let reached = cell.reached();
        bind_result_authz(&mut cell, &scope, &authorizer);
        Ok(Self {
            scope,
            authorizer,
            pack_seal: None,
            accepted_sets: crate::kernel_set::AcceptedSets::default(),
            definitions: RwLock::new(()),
            cell: Mutex::new(Some(cell)),
            readers,
            waiting: std::sync::atomic::AtomicUsize::new(0),
            reads: RwLock::new(()),
            pseudonyms: None,
            markings: Mutex::new(None),
            views: Mutex::new(None),
            view_results: Mutex::new(CachedViewResults::default()),
            compiled_pack: RwLock::new(None),
            #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
            scanned_records: norn_ir::ResourceLimitProfile::norn_limits_v1()
                .question_limits()
                .max_scanned_records,
            door: door::Door::new(Arc::default(), reached),
            timers: crate::timer_service::TimerPolicy::default(),
            #[cfg(not(target_arch = "wasm32"))]
            hosted_v2: std::sync::Mutex::default(),
            #[cfg(not(target_arch = "wasm32"))]
            receipt_key: std::sync::OnceLock::new(),
        })
    }

    #[must_use]
    pub(crate) fn with_clock(mut self, clock: Arc<crate::clock::ManualClock>) -> Self {
        self.door = self.door.with_clock(clock);
        self
    }

    pub(crate) fn set_compiled_pack(&self, pack: Option<crate::pack_registry::InstalledPack>) {
        match self.compiled_pack.write() {
            Ok(mut guard) => *guard = pack,
            Err(poisoned) => *poisoned.into_inner() = pack,
        }
    }

    pub(crate) fn compiled_pack(&self) -> Option<Arc<crate::pack_registry::CompiledPack>> {
        self.compiled_pack
            .read()
            .ok()?
            .as_ref()
            .map(|installed| Arc::clone(installed.pack()))
    }

    pub(crate) fn compiled_pack_at(
        &self,
        version: u64,
        receipt: &str,
    ) -> Option<Arc<crate::pack_registry::CompiledPack>> {
        self.compiled_pack
            .read()
            .ok()?
            .as_ref()?
            .at(version, receipt)
    }

    pub(crate) fn shrink_memory(&self) {
        self.accepted_sets.forget_all();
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
        if let Some(readers) = &self.readers {
            readers.close_idle(true);
        }
        if let Ok(cell) = self.cell() {
            cell.owner().shrink_memory();
        }
    }

    #[must_use]
    pub fn with_authorizer(mut self, authorizer: impl Authorizer + 'static) -> Self {
        self.rebind_authorizer(Arc::new(authorizer));
        self
    }

    pub fn serving(&self) -> Result<Serving, Refusal> {
        Ok(Serving::of(self.cell()?.owner().model()))
    }
    #[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
    pub(crate) fn use_pseudonym_secret(
        &mut self,
        secret: &crate::pseudonym_secret::PseudonymSecret,
    ) {
        self.pseudonyms = Some(crate::privacy::PseudonymKey::derive(secret, &self.scope));
    }
    pub(crate) const fn pseudonym_key(&self) -> Option<&crate::privacy::PseudonymKey> {
        self.pseudonyms.as_ref()
    }
    pub(crate) fn audits(&self, actor: &str) -> bool {
        self.authorizer.audits(actor)
    }
    pub(crate) fn reveals(&self, actor: &str, marking_id: &str) -> bool {
        self.authorizer.reveal(actor, marking_id)
    }
    #[must_use]
    pub const fn scope(&self) -> &CellScope {
        &self.scope
    }
    pub fn verified_head(&self) -> Result<norn_cell::LedgerHead, Refusal> {
        self.cell()?.owner().verified_head().map_err(Refusal::host)
    }
    pub fn definition_read(&self) -> Result<RwLockReadGuard<'_, ()>, Refusal> {
        self.definitions.read().map_err(Refusal::host)
    }
    pub fn definition_write(&self) -> Result<std::sync::RwLockWriteGuard<'_, ()>, Refusal> {
        self.definitions.write().map_err(Refusal::host)
    }
    pub fn read_access(
        &self,
        scope: &ScopeQuery,
        request: &ReadRequest<'_>,
    ) -> Result<RwLockReadGuard<'_, ()>, Refusal> {
        let epoch = self.definition_read();
        self.read_allowed(scope, request)?;
        epoch
    }
    pub(crate) fn read_allowed(
        &self,
        scope: &ScopeQuery,
        request: &ReadRequest<'_>,
    ) -> Result<(), Refusal> {
        let allowed = self.read_permitted(request);
        let scoped = self
            .scope
            .admit(scope.org_id.as_deref(), scope.environment_id.as_deref());
        if !allowed || scoped.is_err() {
            return Err(read_denied());
        }
        Ok(())
    }
    pub(crate) fn read_permitted(&self, request: &ReadRequest<'_>) -> bool {
        let physical = self.scope.authz_key();
        let access = request.access;
        let matches = request.matches_physical_scope(&physical);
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
    pub(crate) fn admit_request(&self) -> Result<(), Refusal> {
        if let Some(answer) = self.admit_during_a_save() {
            return answer;
        }
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let guard = self.cell.lock();
        self.waiting.fetch_sub(1, Ordering::AcqRel);
        let guard = guard.map_err(Refusal::host)?;
        let cell = guard
            .as_ref()
            .ok_or_else(|| Refusal::host("the cell is unavailable"))?;
        self.door.admit_request(cell.owner())
    }
    fn admit_during_a_save(&self) -> Option<Result<(), Refusal>> {
        if self.readers.is_none()
            || !matches!(
                self.cell.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            )
        {
            return None;
        }
        let answer = self
            .reads()
            .to_admit(|store| self.door.admit_request(store));
        match answer {
            Err(refusal) if refusal.code != crate::refusal::codes::NO_ACTIVE_ACCESS => None,
            answer => Some(answer),
        }
    }
    fn locked_cell(&self) -> Result<CellGuard<'_, E>, Refusal> {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let guard = self.cell.lock();
        self.waiting.fetch_sub(1, Ordering::AcqRel);
        let guard = guard.map_err(Refusal::host)?;
        let cell = CellGuard::taken(guard, &self.door)?;
        Refusal::check_scrub(cell.owner().scrub_status())?;
        Ok(cell)
    }
    pub(crate) fn cell(&self) -> Result<CellGuard<'_, E>, Refusal> {
        let cell = self.locked_cell()?;
        self.door.sign_ins.ready(&cell)?;
        self.door.admit(cell.owner())?;
        Ok(cell)
    }
    pub(crate) fn standing(
        &self,
        cell: &ActionCell<E>,
        caller: &crate::LocalActor,
    ) -> Result<Standing, Refusal> {
        self.door.standing(cell.owner(), caller)
    }
    pub fn ingest(
        &self,
        rows: &[(
            Observed<RuntimeValue>,
            norn_cell::mapping_bundle::MappingInput,
        )],
    ) -> Result<Vec<Ingested>, Refusal> {
        self.ingest_within(rows, None).map(|report| report.outcomes)
    }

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
        let held = self.cell.lock().map_err(Refusal::host)?;
        let mut cell = CellGuard::taken(held, &self.door)?;
        self.door.sign_ins.ready(&cell)?;
        self.door.admit(cell.owner())?;
        Ok(step(&mut cell))
    }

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

    pub(crate) fn prove_next_records(
        &self,
        waited: std::time::Duration,
        now_ms: u64,
    ) -> Result<norn_cell::ProofStep, Refusal> {
        self.plan_tallies()?;
        let (cell, waited_here) = self.cell_after_requests()?;
        let begun = std::time::Instant::now();
        norn_cell::take_turn(
            waited.saturating_add(waited_here),
            || begun.elapsed(),
            |spent| cell.owner().prove_next_records(now_ms, spent),
        )
        .map_err(Refusal::host)
    }

    pub(crate) fn cell_after_requests(
        &self,
    ) -> Result<(CellGuard<'_, E>, std::time::Duration), Refusal> {
        let asked = std::time::Instant::now();
        self.let_waiting_requests_in();
        let cell = self.cell()?;
        Ok((cell, asked.elapsed()))
    }

    pub(crate) fn let_waiting_requests_in(&self) {
        let started = std::time::Instant::now();
        while self.waiting.load(std::sync::atomic::Ordering::Acquire) > 0
            && started.elapsed() < YIELD_BOUND
        {
            std::thread::sleep(YIELD_PAUSE);
        }
    }

    pub fn serves_object_type(&self, name: &str) -> Result<bool, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        Ok(cell
            .owner()
            .model()
            .object_types()
            .any(|declared| declared.name.as_str() == name))
    }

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

    pub fn object_type_names(&self) -> Result<Vec<String>, Refusal> {
        let cell = self.cell()?;
        Ok(cell
            .owner()
            .model()
            .object_types()
            .map(|object_type| object_type.name.as_str().to_owned())
            .collect())
    }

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

    pub fn active_definitions_version(&self) -> Result<Option<u64>, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        cell.owner()
            .read()
            .active_definitions_version()
            .map_err(Refusal::host)
    }

    pub fn active_definitions(&self) -> Result<Option<InstalledDefinitionSet>, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        cell.owner()
            .read()
            .installed_definitions(None)
            .map_err(Refusal::host)
    }

    pub fn install_definitions(
        &self,
        candidate_model: Model,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
    ) -> Result<InstalledDefinitionSet, Refusal> {
        self.install_definitions_checked(candidate_model, input, expected_version, |_| Ok(()))
    }

    pub fn install_definitions_checked(
        &self,
        candidate_model: Model,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
        check: impl FnOnce(&HostStore<E>) -> Result<(), Refusal>,
    ) -> Result<InstalledDefinitionSet, Refusal> {
        self.install_definitions_with(Some(candidate_model), input, expected_version, check, &[])
    }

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
            (None, Members::default(), None),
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

    pub(crate) fn install_reopened_definitions(
        &self,
        model: Model,
        input: InstalledDefinitionInput,
        expected_version: u64,
        check: impl FnOnce(&HostStore<E>) -> Result<(), Refusal>,
        known: Known<'_>,
    ) -> Result<InstalledDefinitionSet, Refusal> {
        self.install_with_model(input, Some(expected_version), check, &[], known, |_, _| {
            Ok(model)
        })
    }

    fn install_with_model(
        &self,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
        check: impl FnOnce(&HostStore<E>) -> Result<(), Refusal>,
        riding: &[norn_cell::retained::RetainedDefinitionChange],
        (snapshot, mut members, mut by): Known<'_>,
        model: impl FnOnce(&str, Serving) -> Result<Model, Refusal>,
    ) -> Result<InstalledDefinitionSet, Refusal> {
        let _epoch = self.definition_write()?;
        let mut cell = self.cell()?;
        check(cell.owner())?;
        let mut input = input;
        self.enforce_pack_seal(cell.owner(), &mut input, expected_version)?;
        self.timers.admit(&input.canonical_set)?;
        let candidate_model = model(&input.canonical_set, serves_actions(cell.owner().model()))?;
        let _caught_up = members.read_on(self, cell.owner(), 0);
        self.door
            .admit_declaration(self, &cell, &candidate_model, &members)?;
        drop(members);
        if let Some(by) = &mut by
            && let Some(operation) = &by.operation
        {
            by.approver_has_access = self.approver_has_access(&cell, operation)?;
        }
        let installed = if riding.is_empty() {
            cell.install_definitions_by(
                candidate_model,
                &input,
                expected_version,
                (snapshot, by.as_ref()),
            )
        } else {
            cell.install_definitions_riding(candidate_model, &input, expected_version, riding)
        };
        let installed = installed.map_err(install_backfill::map_install_error)?;
        self.model_changed(&cell);
        self.accepted_sets.forget_other_than(&installed);
        Ok(installed)
    }

    pub(crate) fn approver_has_access(
        &self,
        cell: &ActionCell<E>,
        operation: &str,
    ) -> Result<bool, Refusal> {
        let change = cell.owner().change(operation).map_err(Refusal::host)?;
        match change.and_then(|change| change.approval) {
            Some(approval) => {
                let ended = self
                    .door
                    .sign_ins
                    .revocation_epoch(cell, &approval.person)?;
                let given = crate::signed_in::SignedIn::new(None, approval.at_ms / 1000);
                Ok(given.outlives(ended) && self.door.admits_person(cell, &approval.person)?)
            }
            None => Ok(false),
        }
    }

    pub(crate) fn open_for(
        &self,
        entry: (&str, &str, &str),
    ) -> Result<norn_cell::EmergencyAccess, Refusal> {
        let mut cell = self.cell()?;
        self.door.open_for(&mut cell, entry)
    }

    pub(crate) fn end_sign_ins(
        &self,
        entry: (&str, &str, &str),
        at_secs: u64,
    ) -> Result<norn_cell::SignInsEnded, Refusal> {
        let mut cell = self.cell()?;
        self.door.sign_ins.end(&mut cell, entry, at_secs)
    }

    pub(crate) fn revocation_epoch(&self, person: &str) -> Result<u64, Refusal> {
        if let Some(epoch) = self.door.sign_ins.kept_epoch(person) {
            return Ok(epoch);
        }
        self.door
            .sign_ins
            .revocation_epoch(&*self.locked_cell()?, person)
    }

    pub(crate) fn newest_end_of_sign_ins(&self) -> Result<u64, Refusal> {
        self.door.sign_ins.newest_end(&*self.locked_cell()?)
    }

    pub(crate) fn admit_declaration(
        &self,
        cell: &ActionCell<E>,
        candidate: &Model,
        saved: &SavedCallers,
    ) -> Result<door::Losing, Refusal> {
        self.door
            .admit_declaration(self, cell, candidate, &saved.members)?;
        self.losing_access(cell, candidate, saved)
    }

    pub(crate) fn losing_access(
        &self,
        cell: &ActionCell<E>,
        candidate: &Model,
        saved: &SavedCallers,
    ) -> Result<door::Losing, Refusal> {
        self.door.losing_access(self, cell, candidate, saved)
    }

    pub(crate) fn cell_with_callers(
        &self,
        candidate: Option<&Model>,
        a_turn: u32,
    ) -> Result<(CellGuard<'_, E>, SavedCallers), Refusal> {
        let mut cell = self.cell()?;
        let mut saved = SavedCallers::default();
        if let Some(candidate) = candidate {
            saved.members = self.door.members_needed(&cell, candidate);
        }
        for _ in 0..MOST_MEMBER_TURNS {
            if saved.members.read_on(self, cell.owner(), MEMBERS_A_TURN) {
                break;
            }
            drop(cell);
            self.let_waiting_requests_in();
            cell = self.cell()?;
        }
        if candidate
            .and_then(|candidate| door::new_membership(&cell, candidate))
            .is_none()
        {
            return Ok((cell, saved));
        }
        let (mut turns, mut failures) = (None, 0_u8);
        loop {
            drop(cell);
            self.let_waiting_requests_in();
            cell = self.cell()?;
            let actors = (norn_kernel::ACTION_CALL_TYPE, "actor");
            let left = cell
                .owner()
                .read_held_texts(actors, &mut saved.held, a_turn);
            let caught_up = saved.all;
            saved.all = matches!(left, Ok(0));
            if let Ok(left) = left {
                let most = turns.get_or_insert_with(|| {
                    let needed = left.div_ceil(u64::from(a_turn.max(1)));
                    needed.saturating_mul(2).saturating_add(SPARE_TURNS)
                });
                *most = most.saturating_sub(1);
            } else {
                failures = failures.saturating_add(1);
            }
            if (caught_up && saved.all) || turns == Some(0) || failures == MOST_FAILURES {
                let _caught_up = saved.members.read_on(self, cell.owner(), 0);
                return Ok((cell, saved));
            }
        }
    }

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
        if let Some(readers) = &self.readers {
            readers.close_idle(true);
        }
        let types: Vec<norn_ir::ObjectTypeDef> =
            cell.owner().model().object_types().cloned().collect();
        self.authorizer.model_changed(&types);
    }
}

type Known<'a> = (
    Option<&'a norn_cell::store::DefinitionSnapshot>,
    Members,
    Option<norn_cell::promotion::Installer>,
);

pub const PAGE_ROWS: usize = 100;

const YIELD_BOUND: std::time::Duration = std::time::Duration::from_millis(250);
const YIELD_PAUSE: std::time::Duration = std::time::Duration::from_micros(200);
pub(crate) const CALLS_A_TURN: u32 = 2_500;
const MEMBERS_A_TURN: usize = 250;
const MOST_MEMBER_TURNS: usize = 1_000;
const SPARE_TURNS: u64 = 16;
const MOST_FAILURES: u8 = 3;

#[must_use]
pub fn page_count(
    rows: &[(
        Observed<RuntimeValue>,
        norn_cell::mapping_bundle::MappingInput,
    )],
) -> usize {
    pages(rows, false).len()
}

type Page<'a> = (
    &'a norn_cell::mapping_bundle::MappingInput,
    Vec<(usize, &'a Observed<RuntimeValue>)>,
);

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

fn member_position(records: &[String], cursor: &mut usize, id: &str) -> Option<usize> {
    let at = records
        .get(*cursor..)?
        .iter()
        .position(|record| record == id)?
        .saturating_add(*cursor);
    *cursor = at.saturating_add(1);
    Some(at)
}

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
