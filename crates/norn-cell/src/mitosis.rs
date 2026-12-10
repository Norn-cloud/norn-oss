//! Partition a quiesced native cell by replaying its verified journal into
//! two fresh cell identities. Keep the parent fenced at the host until
//! routing switches, including its outbox delivery and timers.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::FactChange;
use norn_kernel::{FactKey, cell_host::JsonObject};
use serde::{Deserialize, Serialize};

use crate::cell_identity::CellId;
use crate::codec::hash_json;
use crate::engine::{NativeEngine, SqlEngine};
use crate::export::{ExportManifest, ExportRecord};
use crate::{CellError, CellStore, EffectRow, LinkChange, Model, PendingCommand, PendingTimer};

mod image;
use image::Image;

/// Which child owns a fact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartitionSide {
    /// The left child.
    Left,
    /// The right child.
    Right,
}

/// A child's logical identity and definition admission scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitChild {
    /// Fresh logical cell identity allocated by the host.
    pub cell_id: CellId,
    /// The scope admitted by the parent's retained definitions.
    pub scope: String,
}

/// Destination identities and explicit ownership of pending effects.
#[derive(Clone, Debug)]
pub struct SplitPlan {
    /// Left child.
    pub left: SplitChild,
    /// Right child.
    pub right: SplitChild,
    /// Each pending command ID must name its owning live fact.
    pub command_owners: BTreeMap<String, FactKey>,
    /// Each pending timer ID must name its owning live fact.
    pub timer_owners: BTreeMap<String, FactKey>,
}

/// Content-addressed evidence for the split at the parent's pinned head.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MitosisReceipt {
    /// Parent cell identity.
    pub parent_cell: CellId,
    /// Parent event sequence.
    pub parent_head_seq: u64,
    /// Parent ledger hash.
    pub parent_head_hash: String,
    /// Parent commit count, including commits without events.
    pub parent_head_commits: u64,
    /// Left child identity and scope.
    pub left: SplitChild,
    /// Right child identity and scope.
    pub right: SplitChild,
    /// Number of live facts in the left child.
    pub left_count: usize,
    /// Number of live facts in the right child.
    pub right_count: usize,
    /// Left child's conserved-state checksum.
    pub left_checksum: String,
    /// Right child's conserved-state checksum.
    pub right_checksum: String,
    /// Cross-boundary links. Successful splits have none.
    pub cross_boundary_links: Vec<FactKey>,
    /// Domain-separated digest of the receipt with this field empty.
    pub digest: String,
}

/// Both independently writable in-memory children and their receipt.
pub type SplitResult = (CellStore<NativeEngine>, CellStore<NativeEngine>, MitosisReceipt);

type Owners = BTreeMap<FactKey, PartitionSide>;
type Rows = BTreeMap<String, BTreeSet<String>>;

const fn refuse(code: &'static str) -> CellError {
    CellError::ComputeRefused(code)
}

fn assign_effects<'a>(
    ids: impl Iterator<Item = &'a String>,
    effect_owners: &BTreeMap<String, FactKey>,
    owners: &Owners,
) -> Result<BTreeMap<&'a str, PartitionSide>, CellError> {
    let mut assigned = BTreeMap::new();
    for id in ids {
        let side = effect_owners.get(id).and_then(|owner| owners.get(owner))
            .ok_or_else(|| refuse("mitosis.effect_owner_missing"))?;
        assigned.insert(id.as_str(), *side);
    }
    if assigned.len() != effect_owners.len() {
        return Err(refuse("mitosis.unknown_effect"));
    }
    Ok(assigned)
}

fn owner(store: &CellStore<NativeEngine>, owners: &Owners, ty: &str, key: &str)
    -> Result<PartitionSide, CellError>
{
    let root = store.read().root_type(ty)?;
    owners.get(&FactKey::new(root, key)).copied()
        .ok_or_else(|| refuse("mitosis.fact_owner_missing"))
}

fn link_owner(store: &CellStore<NativeEngine>, owners: &Owners, change: &LinkChange)
    -> Result<PartitionSide, CellError>
{
    let (ty, link, source, target, target_type) = match change {
        LinkChange::Add { object_type, link, source, target, target_type, .. }
        | LinkChange::Remove { object_type, link, source, target, target_type } =>
            (object_type, link, source, target, target_type),
    };
    let schema = store.model().schema();
    let declaration = store.model().chain(ty)?.iter()
        .find_map(|ty| schema.link_table(ty, link))
        .ok_or_else(|| refuse("mitosis.link_type_missing"))?;
    let target_type = target_type.as_deref().unwrap_or(declaration.target.as_str());
    let from = owner(store, owners, ty, source)?;
    if from != owner(store, owners, target_type, target)? {
        return Err(refuse("mitosis.cross_boundary_link"));
    }
    Ok(from)
}

fn retain<T>(items: &mut Vec<T>, mut keep: impl FnMut(&T) -> Result<bool, CellError>)
    -> Result<(), CellError>
{
    let mut selected = Vec::new();
    for item in std::mem::take(items) {
        if keep(&item)? {
            selected.push(item);
        }
    }
    *items = selected;
    Ok(())
}

fn replay(
    child: &mut CellStore<NativeEngine>, mut record: ExportRecord, side: PartitionSide,
    owners: &Owners, commands: &BTreeMap<&str, (PartitionSide, &PendingCommand)>,
    timers: &BTreeMap<&str, (PartitionSide, &PendingTimer)>,
) -> Result<(), CellError> {
    if record.definition_install.is_some() {
        child.install_retained_definitions(&record)?;
        return Ok(());
    }
    let seq = record.receipt.body.commit_seq;
    let batch = &mut record.batch;
    retain(&mut batch.writes, |write| {
        let (ty, key) = write.target();
        Ok(owner(child, owners, ty, key)? == side)
    })?;
    retain(&mut batch.facts, |fact| {
        let (ty, key) = match fact {
            FactChange::Create { object_type, key, .. }
            | FactChange::Set { object_type, key, .. }
            | FactChange::Delete { object_type, key }
            | FactChange::Transition { object_type, key, .. } => (object_type, key),
        };
        Ok(owner(child, owners, ty.as_str(), key)? == side)
    })?;
    retain(&mut batch.links, |link| Ok(link_owner(child, owners, link)? == side))?;
    if batch.writes.is_empty() && batch.facts.is_empty() && batch.links.is_empty() {
        *batch = crate::CommitBatch {
            scope: std::mem::take(&mut batch.scope),
            world: std::mem::take(&mut batch.world),
            logical_time: batch.logical_time,
            effects: std::mem::take(&mut batch.effects),
            ..crate::CommitBatch::default()
        };
    }
    batch.effects.retain_mut(|effect| match effect {
        EffectRow::Enqueue { command } => commands.get(command.command_id.as_str())
            .is_some_and(|(owner, row)| {
                command.enqueue_position = None;
                if *owner == side && row.commit_seq == seq && row.command == *command {
                    command.enqueue_position = Some(row.position);
                    true
                } else {
                    false
                }
            }),
        EffectRow::Schedule { timer } => timers.get(timer.timer_id.as_str())
            .is_some_and(|(owner, row)| *owner == side && row.commit_seq == seq && row.timer == *timer),
        EffectRow::CancelTimer { .. } | EffectRow::ClaimPerform { .. }
        | EffectRow::ReconcileOutbox { .. } | EffectRow::RecordCompensation { .. }
        | EffectRow::RecordLateOutcome { .. } => false,
    });
    batch.events.clear();
    child.commit_retained_batch(&record)?;
    Ok(())
}

fn valid_children(parent: &Image, left: &SplitChild, right: &SplitChild) -> Result<(), CellError> {
    if left.cell_id == right.cell_id || left.cell_id == parent.child.cell_id
        || right.cell_id == parent.child.cell_id
        || left.scope != parent.child.scope || right.scope != parent.child.scope
    {
        return Err(refuse("mitosis.invalid_child_binding"));
    }
    Ok(())
}

fn check_partition<T: PartialEq>(
    parent: &T, left: T, right: T, merge: impl FnOnce(T, T) -> Option<T>,
) -> Result<(), CellError> {
    if merge(left, right).as_ref() != Some(parent) {
        return Err(refuse("mitosis.conservation_mismatch"));
    }
    Ok(())
}

fn receipt(parent: &Image, left: &Image, right: &Image) -> Result<MitosisReceipt, CellError> {
    valid_children(parent, &left.child, &right.child)?;
    for child in [left, right] {
        if child.definitions != parent.definitions || child.model_hash != parent.model_hash
            || child.head.commits != parent.head.commits
        {
            return Err(refuse("mitosis.definition_or_head_mismatch"));
        }
    }
    check_partition(&parent.rows, left.rows.clone(), right.rows.clone(), |mut left, right| {
        for (table, rows) in right {
            let existing = left.entry(table).or_default();
            if !existing.is_disjoint(&rows) {
                return None;
            }
            existing.extend(rows);
        }
        Some(left)
    })?;
    let commands = |image: &Image| image.commands.iter().map(|row| {
        (row.command.command_id.clone(), row.clone())
    }).collect::<BTreeMap<_, _>>();
    let timers = |image: &Image| image.timers.iter().map(|row| {
        (row.timer.timer_id.clone(), row.clone())
    }).collect::<BTreeMap<_, _>>();
    check_partition(&commands(parent), commands(left), commands(right), disjoint_union)?;
    check_partition(&timers(parent), timers(left), timers(right), disjoint_union)?;
    let mut result = MitosisReceipt {
        parent_cell: parent.child.cell_id.clone(),
        parent_head_seq: parent.head.seq,
        parent_head_hash: parent.head.hash.clone(),
        parent_head_commits: parent.head.commits,
        left: left.child.clone(),
        right: right.child.clone(),
        left_count: left.facts.len(),
        right_count: right.facts.len(),
        left_checksum: left.checksum()?,
        right_checksum: right.checksum()?,
        cross_boundary_links: Vec::new(),
        digest: String::new(),
    };
    result.digest = hash_json(&("norn.mitosis.receipt/1", &result))?;
    Ok(result)
}

fn disjoint_union<T>(mut left: BTreeMap<String, T>, right: BTreeMap<String, T>)
    -> Option<BTreeMap<String, T>>
{
    for (id, value) in right {
        if left.insert(id, value).is_some() {
            return None;
        }
    }
    Some(left)
}

/// Materialize a deterministic partition. The host must quiesce the parent
/// before calling and retire its serving route before activating either child.
///
/// Pending commands must be unclaimed, and effects must have explicit fact
/// owners. A split refuses cross-partition links and unsupported replay inputs
/// instead of publishing a partially reconstructed child.
///
/// # Errors
/// Invalid ownership or bindings, a changed parent, unproven history, or any
/// difference between the source and combined destination state.
pub fn mitosis(
    parent: &CellStore<NativeEngine>, plan: &SplitPlan,
    partition: impl Fn(&FactKey, &JsonObject) -> PartitionSide,
) -> Result<SplitResult, CellError> {
    let (left, right) = parent.conn.read_snapshot(|| {
        let source = Image::read(parent)?;
        valid_children(&source, &plan.left, &plan.right)?;
        let mut owners = Owners::new();
        for fact in &source.facts {
            let key = FactKey::new(&fact.object_type, &fact.id);
            let side = partition(&key, &fact.values);
            owners.insert(FactKey::new(parent.read().root_type(&fact.object_type)?, &fact.id), side);
            owners.insert(key, side);
        }
        let assigned = assign_effects(source.commands.iter().map(|row| &row.command.command_id),
            &plan.command_owners, &owners)?;
        let commands = source.commands.iter().map(|row| {
            let id = row.command.command_id.as_str();
            let side = assigned.get(id).ok_or_else(|| refuse("mitosis.effect_owner_missing"))?;
            let records = crate::outbox_ledger::load_epochs(&parent.conn, id)?;
            if row.result.is_some() || parent.perform_is_fenced(id)?
                || !matches!(records.as_slice(), [(_, records)] if records.len() == 1)
            {
                return Err(refuse("mitosis.unresolved_command_history"));
            }
            Ok((id, (*side, row)))
        }).collect::<Result<BTreeMap<_, _>, CellError>>()?;
        let assigned = assign_effects(source.timers.iter().map(|row| &row.timer.timer_id),
            &plan.timer_owners, &owners)?;
        let timers = source.timers.iter().map(|row| {
            let id = row.timer.timer_id.as_str();
            assigned.get(id).map(|side| (id, (*side, row)))
                .ok_or_else(|| refuse("mitosis.effect_owner_missing"))
        }).collect::<Result<BTreeMap<_, _>, _>>()?;
        let mut manifest = ExportManifest::default();
        let mut records = (1..=source.head.commits).map(|seq| {
            let record = parent.export_record(seq)?.ok_or_else(|| refuse("mitosis.journal_gap"))?;
            manifest = record.advance(&manifest)
                .map_err(|error| CellError::HistoricalValueUnproven(error.to_string()))?;
            if record.batch.quantity.is_some() || record.batch.consumes.is_some()
                || !record.batch.marking_events.is_empty()
                || record.receipt.body.is_incomplete_atomic_frontier()
            {
                return Err(refuse("mitosis.unsupported_replay"));
            }
            Ok(record)
        });
        let first = records.next().transpose()?.ok_or_else(|| refuse("mitosis.empty_journal"))?;
        let initial = first.initial_model.as_ref()
            .or_else(|| first.definition_install.as_ref().map(|install| &install.model))
            .ok_or_else(|| refuse("mitosis.initial_model_missing"))?;
        let model = Model::from_retained_snapshot(initial)?;
        let open = |child: &SplitChild| {
            let mut store = CellStore::from_engine_with_identity_source(
                NativeEngine::open_in_memory()?, model.clone(), |_| Ok(child.cell_id.clone()),
            )?;
            store.bind("scope", &child.scope)?;
            Ok::<_, CellError>(store)
        };
        let (mut left, mut right) = (open(&plan.left)?, open(&plan.right)?);
        for record in std::iter::once(Ok(first)).chain(records) {
            let record = record?;
            replay(&mut left, record.clone(), PartitionSide::Left, &owners, &commands, &timers)?;
            replay(&mut right, record, PartitionSide::Right, &owners, &commands, &timers)?;
        }
        Ok((left, right))
    })?;
    let evidence = snapshot_receipt(parent, &left, &right)?;
    Ok((left, right, evidence))
}

fn snapshot_receipt(parent: &CellStore, left: &CellStore, right: &CellStore)
    -> Result<MitosisReceipt, CellError>
{
    parent.conn.read_snapshot(|| left.conn.read_snapshot(|| right.conn.read_snapshot(|| {
        receipt(&Image::read(parent)?, &Image::read(left)?, &Image::read(right)?)
    })))
}

/// Verify disjointness, completeness and exact definition parity at the
/// recorded heads. Run before applying subsequent child commits.
///
/// # Errors
/// Any difference in identity, frontier, conserved state, or receipt digest.
pub fn verify_mitosis(
    parent: &CellStore, left: &CellStore, right: &CellStore, expected: &MitosisReceipt,
) -> Result<(), CellError> {
    if &snapshot_receipt(parent, left, right)? != expected {
        return Err(refuse("mitosis.receipt_mismatch"));
    }
    Ok(())
}
