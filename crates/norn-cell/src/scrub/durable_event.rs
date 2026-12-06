//! Resumable, row-budget-bounded durable fact-event proof verifier for
//! `Phase::History`. Replaces unbounded 4,097-row emission scans and
//! unbounded packed export reads with keyset-paginated cursors under `RowBudget`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use norn_ir::RuntimeValue as Value;

use super::RowBudget;
use crate::engine::{SqlEngine, SqlRow, params};
use crate::history::{FactSnapshot, IndexedReceipt, materialize_historical_values, unproven_event};
use crate::payload_storage::ExportDecodeCursor;
use crate::read::{StoreReader, to_i64, to_u64};
use crate::store::InstalledDefinitionSet;
use crate::system::FACT_VALUES;
use crate::{CellError, Model};

const MAX_EMISSIONS: usize = 4096;
const EMISSION_PAGE_CAP: usize = 64;

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct EmissionScan {
    world: String,
    commit_seq: u64,
    key: norn_kernel::FactKey,
    receipt: Arc<IndexedReceipt>,
    after_version: u64,
    total_seen: usize,
    pages_done: bool,
    pending_versions: VecDeque<u64>,
}

impl EmissionScan {
    fn new(
        world: &str,
        commit_seq: u64,
        key: norn_kernel::FactKey,
        receipt: Arc<IndexedReceipt>,
    ) -> Self {
        Self {
            world: world.to_owned(),
            commit_seq,
            key,
            receipt,
            after_version: 0,
            total_seen: 0,
            pages_done: false,
            pending_versions: VecDeque::new(),
        }
    }

    fn next_snapshot<E: SqlEngine>(
        &mut self,
        reader: &StoreReader<'_, E>,
        budget: &mut RowBudget,
    ) -> Result<EmissionStep, CellError> {
        if self.pending_versions.is_empty() && !self.pages_done {
            if budget.exhausted() {
                return Ok(EmissionStep::Yield);
            }
            let root = reader.root_type_or_self(self.key.object_type.as_str())?;
            let limit = budget.remaining().min(EMISSION_PAGE_CAP);
            let rows = reader.conn.query(
                &format!(
                    "SELECT \"version\" FROM \"{FACT_VALUES}\" WHERE \"world\" = ?1 AND \"commit_seq\" = ?2 AND \"root_type\" = ?3 AND \"id\" = ?4 AND \"version\" > ?5 ORDER BY \"version\" LIMIT ?6"
                ),
                params![
                    &self.world,
                    to_i64(self.commit_seq, "commit seq")?,
                    root,
                    &self.key.key,
                    to_i64(self.after_version, "fact version")?,
                    to_i64(u64::try_from(limit).unwrap_or(u64::MAX), "emission limit")?,
                ],
            )?;
            let count = rows.len();
            budget.charge(count);
            for raw_row in rows {
                let version = to_u64(SqlRow(raw_row).get(0)?, "fact version")?;
                self.total_seen = self.total_seen.saturating_add(1);
                if self.total_seen > MAX_EMISSIONS {
                    return Err(unproven_event());
                }
                self.after_version = version;
                self.pending_versions.push_back(version);
            }
            if count < limit {
                self.pages_done = true;
            }
        }
        let Some(version) = self.pending_versions.front().copied() else {
            return Ok(EmissionStep::Done);
        };
        if budget.remaining() < 2 {
            return Ok(EmissionStep::Yield);
        }
        let _ = self.pending_versions.pop_front();
        let snapshot = self.prove_snapshot(reader, version)?;
        budget.charge(2);
        if !self.receipt.matches_emission(&self.world, &snapshot) {
            return Err(unproven_event());
        }
        Ok(EmissionStep::Snapshot(Box::new(snapshot)))
    }

    fn prove_snapshot<E: SqlEngine>(
        &self,
        reader: &StoreReader<'_, E>,
        version: u64,
    ) -> Result<FactSnapshot, CellError> {
        reader.proven_snapshot_with_receipt(
            &self.world,
            self.key.object_type.as_str(),
            &self.key.key,
            version,
            Some(&self.receipt),
        )
    }
}

enum EmissionStep {
    Yield,
    Snapshot(Box<FactSnapshot>),
    Done,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct SchemaEvolutionState {
    object_type: norn_ir::ObjectTypeName,
    materialized: Arc<BTreeMap<String, Value>>,
    previous_hash: String,
    after_model_hash: String,
    next_version: u64,
    last_version: u64,
    export_cursor: Option<ExportDecodeCursor>,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
enum ModifiedPhase {
    VerifyAfter,
    VerifyBefore,
    EvolveBefore(Box<SchemaEvolutionState>),
    ScanEmissions { matched_after: bool },
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct ModifiedState {
    key: norn_kernel::FactKey,
    before_version: u64,
    after_version: u64,
    before: Arc<BTreeMap<String, Value>>,
    after: Arc<BTreeMap<String, Value>>,
    phase: ModifiedPhase,
    scan: EmissionScan,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
enum WriterModelCache {
    Empty,
    Loading(ExportDecodeCursor),
    Loaded {
        model_hash: String,
        model: Arc<Model>,
    },
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
enum CreatedPhase {
    Scanning,
    CheckingSnapshot(Arc<FactSnapshot>),
    Done,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct CreatedState {
    values: Arc<BTreeMap<String, Value>>,
    scan: EmissionScan,
    unique_match: Option<Arc<FactSnapshot>>,
    phase: CreatedPhase,
    writer_model: WriterModelCache,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct SetState {
    property: norn_ir::PropertyId,
    value: Arc<Value>,
    scan: EmissionScan,
    matched_count: usize,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
enum DurableKind {
    Modified(Box<ModifiedState>),
    Created(Box<CreatedState>),
    Set(Box<SetState>),
}

/// Resumable verifier for one durable fact event (`created`, `set`, `modified`).
#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
pub(super) struct DurableEventCursor {
    kind: DurableKind,
}

impl DurableEventCursor {
    /// Prepare a resumable cursor if `value` is a durable fact event; returns
    /// `Ok(None)` for ordinary non-fact events.
    pub(super) fn new(
        world: &str,
        commit_seq: u64,
        receipt: &Arc<IndexedReceipt>,
        value: &Value,
    ) -> Result<Option<Self>, CellError> {
        let event = if value.get("op").and_then(Value::as_str) == Some("observed_fact") {
            value.get("event").ok_or_else(unproven_event)?
        } else {
            value
        };
        if !matches!(
            event.get("op").and_then(Value::as_str),
            Some("created" | "set" | "modified")
        ) {
            return Ok(None);
        }
        if [value, event]
            .into_iter()
            .any(|v| v.get("world").is_some_and(|v| v.as_str() != Some(world)))
        {
            return Err(unproven_event());
        }
        let mut canonical = event.clone();
        if let Some(object) = canonical.as_object_mut() {
            object.remove("causality");
            object.remove("world");
        }
        let decoded: norn_kernel::FactEvent =
            norn_ir::runtime::decode(&canonical).map_err(|_invalid| unproven_event())?;
        let kind = match decoded {
            norn_kernel::FactEvent::Modified {
                key,
                before_version,
                after_version,
                before,
                after,
                changed_properties,
            } => {
                let changed = before
                    .keys()
                    .chain(after.keys())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .filter(|property| before.get(*property) != after.get(*property))
                    .map(|property| norn_ir::PropertyId(property.clone()))
                    .collect::<Vec<_>>();
                if changed_properties != changed
                    || before_version.checked_next() != Some(after_version)
                {
                    return Err(unproven_event());
                }
                let scan = EmissionScan::new(world, commit_seq, key.clone(), Arc::clone(receipt));
                DurableKind::Modified(Box::new(ModifiedState {
                    key,
                    before_version: before_version.0,
                    after_version: after_version.0,
                    before: Arc::new(before),
                    after: Arc::new(after),
                    phase: ModifiedPhase::VerifyAfter,
                    scan,
                }))
            }
            norn_kernel::FactEvent::Created { key, values } => {
                let scan = EmissionScan::new(world, commit_seq, key, Arc::clone(receipt));
                DurableKind::Created(Box::new(CreatedState {
                    values: Arc::new(values),
                    scan,
                    unique_match: None,
                    phase: CreatedPhase::Scanning,
                    writer_model: WriterModelCache::Empty,
                }))
            }
            norn_kernel::FactEvent::Set {
                key,
                property,
                value,
            } => {
                let scan = EmissionScan::new(world, commit_seq, key, Arc::clone(receipt));
                DurableKind::Set(Box::new(SetState {
                    property,
                    value: Arc::new(value),
                    scan,
                    matched_count: 0,
                }))
            }
            norn_kernel::FactEvent::CommandEnqueued { .. }
            | norn_kernel::FactEvent::NamingSeriesAllocated { .. }
            | norn_kernel::FactEvent::NamingSeriesCounterSeeded { .. }
            | norn_kernel::FactEvent::Deleted { .. }
            | norn_kernel::FactEvent::Transitioned { .. }
            | norn_kernel::FactEvent::InvariantRefused { .. } => return Err(unproven_event()),
        };
        Ok(Some(Self { kind }))
    }

    /// Advance durable event verification within `budget`; returns `Ok(true)`
    /// once proven, or `Ok(false)` to resume on the next wake.
    pub(super) fn step<E: SqlEngine>(
        &mut self,
        reader: &StoreReader<'_, E>,
        versions: &[InstalledDefinitionSet],
        budget: &mut RowBudget,
    ) -> Result<bool, CellError> {
        match &mut self.kind {
            DurableKind::Modified(state) => step_modified(reader, versions, state, budget),
            DurableKind::Created(state) => step_created(reader, versions, state, budget),
            DurableKind::Set(state) => step_set(reader, state, budget),
        }
    }
}

fn step_modified<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    versions: &[InstalledDefinitionSet],
    state: &mut ModifiedState,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    loop {
        match &mut state.phase {
            ModifiedPhase::VerifyAfter => {
                if budget.remaining() < 2 {
                    return Ok(false);
                }
                reader.verify_fact_snapshot_with_receipt(
                    &state.scan.world,
                    state.key.object_type.as_str(),
                    &state.key.key,
                    state.after_version,
                    &state.after,
                    Some(&state.scan.receipt),
                )?;
                budget.charge(2);
                state.phase = ModifiedPhase::VerifyBefore;
            }
            ModifiedPhase::VerifyBefore => {
                let Some(next_phase) = init_modified_before(reader, versions, state, budget)?
                else {
                    return Ok(false);
                };
                state.phase = next_phase;
            }
            ModifiedPhase::EvolveBefore(evo) => {
                if !step_modified_evolution(reader, versions, evo, &state.before, budget)? {
                    return Ok(false);
                }
                state.phase = ModifiedPhase::ScanEmissions {
                    matched_after: false,
                };
            }
            ModifiedPhase::ScanEmissions { matched_after } => {
                match state.scan.next_snapshot(reader, budget)? {
                    EmissionStep::Yield => return Ok(false),
                    EmissionStep::Snapshot(snapshot) => {
                        if snapshot.version == state.after_version {
                            *matched_after = true;
                        }
                    }
                    EmissionStep::Done => {
                        if !*matched_after {
                            return Err(unproven_event());
                        }
                        return Ok(true);
                    }
                }
            }
        }
    }
}

fn init_modified_before<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    versions: &[InstalledDefinitionSet],
    state: &ModifiedState,
    budget: &mut RowBudget,
) -> Result<Option<ModifiedPhase>, CellError> {
    if state.before_version == 0 {
        if budget.remaining() < 2 {
            return Ok(None);
        }
        reader.verify_fact_snapshot(
            &state.scan.world,
            state.key.object_type.as_str(),
            &state.key.key,
            0,
            &state.before,
        )?;
        budget.charge(2);
        return Ok(Some(ModifiedPhase::ScanEmissions {
            matched_after: false,
        }));
    }
    if budget.remaining() < 6 {
        return Ok(None);
    }
    let before_snap = state.scan.prove_snapshot(reader, state.before_version)?;
    budget.charge(2);
    if before_snap.values.as_ref() == Some(state.before.as_ref()) {
        return Ok(Some(ModifiedPhase::ScanEmissions {
            matched_after: false,
        }));
    }
    let after_snap = state.scan.prove_snapshot(reader, state.after_version)?;
    budget.charge(2);
    if before_snap.object_type != after_snap.object_type {
        return Err(unproven_event());
    }
    let first = reader
        .receipt_for_fact_version(
            &state.scan.world,
            state.key.object_type.as_str(),
            &state.key.key,
            state.before_version,
        )?
        .body
        .definitions_version;
    budget.charge(2);
    let last = state.scan.receipt.receipt().body.definitions_version;
    if first >= last
        || (first != 0
            && find_version(versions, first)
                .is_none_or(|installed| installed.model_hash != before_snap.model_hash))
    {
        return Err(unproven_event());
    }
    Ok(Some(ModifiedPhase::EvolveBefore(Box::new(
        SchemaEvolutionState {
            object_type: norn_ir::ObjectTypeName(after_snap.object_type),
            materialized: Arc::new(before_snap.values.ok_or_else(unproven_event)?),
            previous_hash: before_snap.model_hash,
            after_model_hash: after_snap.model_hash,
            next_version: first.saturating_add(1),
            last_version: last,
            export_cursor: None,
        },
    ))))
}

fn step_modified_evolution<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    versions: &[InstalledDefinitionSet],
    evo: &mut SchemaEvolutionState,
    expected_before: &Arc<BTreeMap<String, Value>>,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    while evo.next_version <= evo.last_version {
        let installed = find_version(versions, evo.next_version).ok_or_else(unproven_event)?;
        if evo.next_version == evo.last_version && installed.model_hash != evo.after_model_hash {
            return Err(unproven_event());
        }
        if installed.model_hash != evo.previous_hash {
            let historical;
            let model = if reader.model().model_hash() == installed.model_hash {
                reader.model()
            } else {
                let Some(record) = step_export_cursor(
                    reader.conn,
                    installed.commit_seq,
                    &mut evo.export_cursor,
                    budget,
                )?
                else {
                    return Ok(false);
                };
                let installation = record
                    .definition_install
                    .as_ref()
                    .ok_or_else(unproven_event)?;
                historical = Model::from_retained_snapshot(&installation.model)?;
                if installation.installed != *installed
                    || historical.model_hash() != installed.model_hash
                    || record.model_hash != installed.model_hash
                {
                    return Err(unproven_event());
                }
                &historical
            };
            evo.materialized = Arc::new(materialize_historical_values(
                model,
                &evo.object_type,
                &evo.materialized,
            )?);
            evo.previous_hash.clone_from(&installed.model_hash);
        }
        evo.next_version = evo.next_version.saturating_add(1);
    }
    if &evo.materialized != expected_before {
        return Err(unproven_event());
    }
    Ok(true)
}

fn step_created<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    versions: &[InstalledDefinitionSet],
    state: &mut CreatedState,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    loop {
        match &state.phase {
            CreatedPhase::CheckingSnapshot(snapshot) => {
                let snapshot = Arc::clone(snapshot);
                let Some(matches) =
                    check_created_snapshot(reader, versions, state, &snapshot, budget)?
                else {
                    return Ok(false);
                };
                state.phase = CreatedPhase::Scanning;
                if matches && state.unique_match.replace(snapshot).is_some() {
                    return Err(unproven_event());
                }
            }
            CreatedPhase::Done => return Ok(true),
            CreatedPhase::Scanning => {
                if state.scan.pages_done && state.scan.pending_versions.is_empty() {
                    let snapshot = state.unique_match.as_ref().ok_or_else(unproven_event)?;
                    if snapshot.version > 1 {
                        if budget.remaining() < 2 {
                            return Ok(false);
                        }
                        reader.verify_prior_absence(snapshot)?;
                        budget.charge(2);
                    }
                    state.phase = CreatedPhase::Done;
                    return Ok(true);
                }
                match state.scan.next_snapshot(reader, budget)? {
                    EmissionStep::Yield => return Ok(false),
                    EmissionStep::Snapshot(snapshot) => {
                        state.phase = CreatedPhase::CheckingSnapshot(Arc::from(snapshot));
                    }
                    EmissionStep::Done => {}
                }
            }
        }
    }
}

fn check_created_snapshot<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    versions: &[InstalledDefinitionSet],
    state: &mut CreatedState,
    snapshot: &FactSnapshot,
    budget: &mut RowBudget,
) -> Result<Option<bool>, CellError> {
    let Some(stored) = &snapshot.values else {
        return Ok(Some(false));
    };
    if stored == state.values.as_ref() {
        return Ok(Some(true));
    }
    let model = if snapshot.model_hash == reader.model().model_hash() {
        reader.model()
    } else {
        let needs_load = !matches!(
            &state.writer_model,
            WriterModelCache::Loaded { model_hash, .. } if model_hash == &snapshot.model_hash
        );
        if needs_load {
            let def_ver = state.scan.receipt.receipt().body.definitions_version;
            let Some(installed) = find_version(versions, def_ver)
                .filter(|installed| installed.model_hash == snapshot.model_hash)
            else {
                return Ok(Some(false));
            };
            let mut cursor =
                match std::mem::replace(&mut state.writer_model, WriterModelCache::Empty) {
                    WriterModelCache::Loading(cursor) => Some(cursor),
                    WriterModelCache::Empty | WriterModelCache::Loaded { .. } => None,
                };
            let Some(record) =
                step_export_cursor(reader.conn, installed.commit_seq, &mut cursor, budget)?
            else {
                if let Some(cursor) = cursor {
                    state.writer_model = WriterModelCache::Loading(cursor);
                }
                return Ok(None);
            };
            if budget.exhausted() {
                state.writer_model = WriterModelCache::Loading(ExportDecodeCursor::ready(record));
                return Ok(None);
            }
            let installation = record
                .definition_install
                .as_ref()
                .ok_or_else(unproven_event)?;
            let install_receipt = reader.receipt_at(installed.commit_seq)?;
            budget.charge(1);
            if installation.installed != *installed
                || install_receipt.as_ref() != Some(&record.receipt)
            {
                return Err(unproven_event());
            }
            let retained = Arc::new(StoreReader::<E>::retained_model_from(
                installed,
                installation,
            )?);
            state.writer_model = WriterModelCache::Loaded {
                model_hash: snapshot.model_hash.clone(),
                model: retained,
            };
        }
        match &state.writer_model {
            WriterModelCache::Loaded { model, .. } => model.as_ref(),
            WriterModelCache::Empty | WriterModelCache::Loading(_) => return Ok(Some(false)),
        }
    };
    Ok(Some(created_values_match(
        model,
        snapshot,
        stored,
        &state.values,
    )))
}

fn created_values_match(
    model: &Model,
    snapshot: &FactSnapshot,
    stored: &BTreeMap<String, Value>,
    supplied: &BTreeMap<String, Value>,
) -> bool {
    let definitions = model.object_types().cloned().collect::<Vec<_>>();
    let catalog = norn_kernel::TypeCatalog::new(&definitions)
        .with_interfaces(model.interfaces())
        .with_property_types(model.property_types());
    let Ok(effective) = catalog.effective_object_values(
        &norn_ir::ObjectTypeName(snapshot.object_type.clone()),
        supplied,
    ) else {
        return false;
    };
    if stored.len() != effective.len() {
        return false;
    }
    effective.iter().all(|(property, value)| {
        stored.get(property).is_some_and(|actual| {
            actual == value
                || value.as_str().is_some_and(|state| {
                    model
                        .lifecycle(&snapshot.object_type, property)
                        .is_ok_and(|declaration| {
                            declaration.is_some_and(|declaration| {
                                declaration.initial.iter().any(|initial| initial == state)
                            })
                        })
                })
        })
    })
}

fn step_set<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    state: &mut SetState,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    loop {
        match state.scan.next_snapshot(reader, budget)? {
            EmissionStep::Yield => return Ok(false),
            EmissionStep::Snapshot(snapshot) => {
                if snapshot
                    .values
                    .as_ref()
                    .and_then(|values| values.get(state.property.as_str()))
                    == Some(state.value.as_ref())
                {
                    state.matched_count = state.matched_count.saturating_add(1);
                    if state.matched_count > 1 {
                        return Err(unproven_event());
                    }
                }
            }
            EmissionStep::Done => {
                if state.matched_count != 1 {
                    return Err(unproven_event());
                }
                return Ok(true);
            }
        }
    }
}

fn find_version(
    versions: &[InstalledDefinitionSet],
    version: u64,
) -> Option<&InstalledDefinitionSet> {
    versions.iter().find(|item| item.version == version)
}

fn step_export_cursor(
    engine: &impl SqlEngine,
    commit_seq: u64,
    slot: &mut Option<ExportDecodeCursor>,
    budget: &mut RowBudget,
) -> Result<Option<Arc<crate::export::ExportRecord>>, CellError> {
    if slot.is_none() {
        if budget.exhausted() {
            return Ok(None);
        }
        *slot =
            Some(ExportDecodeCursor::open(engine, commit_seq, budget)?.ok_or_else(unproven_event)?);
    }
    let Some(cursor) = slot.as_mut() else {
        return Err(unproven_event());
    };
    let Some(record) = cursor.step(engine, budget)? else {
        return Ok(None);
    };
    *slot = None;
    Ok(Some(record))
}
