//! Partition a quiesced native cell by replaying its verified journal into
//! two fresh cell identities. Keep the parent fenced at the host until
//! routing switches, including its outbox delivery and timers.

use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::{FactKey, LinkKey, cell_host::JsonObject};
use serde::{Deserialize, Serialize};

use crate::cell_identity::CellId;
use crate::codec::hash_json;
use crate::engine::{NativeEngine, SqlEngine};
use crate::{CellError, HostStore, Model};

mod image;
mod replay;

use image::Image;
use replay::replay;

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
    /// Digest of the parent's full commit history.
    pub parent_commits: String,
    /// Model hash shared by the parent and both children.
    pub model_hash: String,
    /// Logical clock shared by the parent and both children.
    pub logical_time: u64,
    /// Digest of the full definition history every child reproduces.
    pub definition_history: String,
    /// Left child event sequence.
    pub left_head_seq: u64,
    /// Left child ledger hash.
    pub left_head_hash: String,
    /// Right child event sequence.
    pub right_head_seq: u64,
    /// Right child ledger hash.
    pub right_head_hash: String,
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
    pub cross_boundary_links: Vec<LinkKey>,
    /// Domain-separated digest of the receipt with this field empty.
    pub digest: String,
}

/// Both independently writable in-memory children and their receipt.
pub type SplitResult = (
    HostStore<NativeEngine>,
    HostStore<NativeEngine>,
    MitosisReceipt,
);

type Owners = BTreeMap<FactKey, PartitionSide>;
type Rows = BTreeMap<String, BTreeSet<String>>;
type Assigned<'a, T> = BTreeMap<&'a str, (PartitionSide, &'a T)>;

const fn refuse(code: &'static str) -> CellError {
    CellError::ComputeRefused(code)
}

fn assign_effects<'a, T>(
    rows: &'a [T],
    id: impl Fn(&'a T) -> &'a str,
    effect_owners: &BTreeMap<String, FactKey>,
    owners: &Owners,
) -> Result<Assigned<'a, T>, CellError> {
    let mut assigned = BTreeMap::new();
    for row in rows {
        let key = id(row);
        let side = effect_owners
            .get(key)
            .and_then(|owner| owners.get(owner))
            .ok_or_else(|| refuse("mitosis.effect_owner_missing"))?;
        assigned.insert(key, (*side, row));
    }
    if assigned.len() != effect_owners.len() {
        return Err(refuse("mitosis.unknown_effect"));
    }
    Ok(assigned)
}

fn valid_children(parent: &Image, left: &SplitChild, right: &SplitChild) -> Result<(), CellError> {
    if left.cell_id == right.cell_id
        || left.cell_id == parent.child.cell_id
        || right.cell_id == parent.child.cell_id
        || left.scope != parent.child.scope
        || right.scope != parent.child.scope
    {
        return Err(refuse("mitosis.invalid_child_binding"));
    }
    Ok(())
}

fn check_partition<T: PartialEq>(
    parent: &T,
    left: T,
    right: T,
    merge: impl FnOnce(T, T) -> Option<T>,
) -> Result<(), CellError> {
    if merge(left, right).as_ref() != Some(parent) {
        return Err(refuse("mitosis.conservation_mismatch"));
    }
    Ok(())
}

fn receipt(parent: &Image, left: &Image, right: &Image) -> Result<MitosisReceipt, CellError> {
    valid_children(parent, &left.child, &right.child)?;
    for child in [left, right] {
        if child.definitions != parent.definitions
            || child.model_hash != parent.model_hash
            || child.head.commits != parent.head.commits
            || child.logical_time != parent.logical_time
            || child.history != parent.history
        {
            return Err(refuse("mitosis.definition_or_head_mismatch"));
        }
        if !parent.meta.is_subset(&child.meta) {
            return Err(refuse("mitosis.unsupported_cell_state"));
        }
        if child.provisioned {
            return Err(refuse("mitosis.unsupported_binding"));
        }
    }
    for (child, other) in [(left, right), (right, left)] {
        if !child.link_ends.is_disjoint(&other.owned) {
            return Err(refuse("mitosis.cross_boundary_link"));
        }
        if !child.link_ends.is_subset(&child.owned) {
            return Err(refuse("mitosis.fact_owner_missing"));
        }
    }
    check_partition(
        &parent.rows,
        left.rows.clone(),
        right.rows.clone(),
        |mut left, right| {
            for (table, rows) in right {
                let existing = left.entry(table).or_default();
                if !existing.is_disjoint(&rows) {
                    return None;
                }
                existing.extend(rows);
            }
            Some(left)
        },
    )?;
    let commands = |image: &Image| {
        image
            .commands
            .iter()
            .map(|row| (row.command.command_id.clone(), row.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    let timers = |image: &Image| {
        image
            .timers
            .iter()
            .map(|row| (row.timer.timer_id.clone(), row.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    check_partition(
        &commands(parent),
        commands(left),
        commands(right),
        disjoint_union,
    )?;
    check_partition(&timers(parent), timers(left), timers(right), disjoint_union)?;
    let mut result = MitosisReceipt {
        parent_cell: parent.child.cell_id.clone(),
        parent_head_seq: parent.head.seq,
        parent_head_hash: parent.head.hash.clone(),
        parent_head_commits: parent.head.commits,
        parent_commits: parent.commits.clone(),
        model_hash: parent.model_hash.clone(),
        logical_time: parent.logical_time,
        definition_history: parent.history.clone(),
        left_head_seq: left.head.seq,
        left_head_hash: left.head.hash.clone(),
        right_head_seq: right.head.seq,
        right_head_hash: right.head.hash.clone(),
        left: left.child.clone(),
        right: right.child.clone(),
        left_count: left.facts.len(),
        right_count: right.facts.len(),
        left_checksum: left.checksum()?,
        right_checksum: right.checksum()?,
        cross_boundary_links: Vec::new(),
        digest: String::new(),
    };
    result.digest = hash_json(&("norn.mitosis.receipt/2", &result))?;
    Ok(result)
}

fn disjoint_union<T>(
    mut left: BTreeMap<String, T>,
    right: BTreeMap<String, T>,
) -> Option<BTreeMap<String, T>> {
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
/// Children use the parent's definition scope and distinct logical identities.
/// Pending commands must be unclaimed, and effects must have explicit fact
/// owners. This replay refuses cross-partition links and lineage, and state
/// whose ownership or replay inputs cannot be established from the journal.
///
/// # Errors
/// Invalid ownership or bindings, a changed parent, unproven history, or any
/// difference between the source and combined destination state.
pub fn mitosis(
    parent: &HostStore<NativeEngine>,
    plan: &SplitPlan,
    partition: impl Fn(&FactKey, &JsonObject) -> PartitionSide,
) -> Result<SplitResult, CellError> {
    let (left, right) = parent.conn.read_snapshot(|| {
        let source = Image::read(parent)?;
        valid_children(&source, &plan.left, &plan.right)?;
        let mut owners = Owners::new();
        for fact in &source.facts {
            let key = FactKey::new(&fact.object_type, &fact.id);
            let side = partition(&key, &fact.values);
            owners.insert(
                FactKey::new(parent.read().root_type(&fact.object_type)?, &fact.id),
                side,
            );
            owners.insert(key, side);
        }
        let commands = assign_effects(
            &source.commands,
            |row| row.command.command_id.as_str(),
            &plan.command_owners,
            &owners,
        )?;
        let timers = assign_effects(
            &source.timers,
            |row| row.timer.timer_id.as_str(),
            &plan.timer_owners,
            &owners,
        )?;
        let mut records = (1..=source.head.commits).map(|seq| {
            let record = parent
                .export_record(seq)?
                .ok_or_else(|| refuse("mitosis.journal_gap"))?;
            check_record(&record)?;
            Ok::<_, CellError>(record)
        });
        let first = records
            .next()
            .transpose()?
            .ok_or_else(|| refuse("mitosis.empty_journal"))?;
        let initial = first
            .initial_model
            .as_ref()
            .or_else(|| {
                first
                    .definition_install
                    .as_ref()
                    .map(|install| &install.model)
            })
            .ok_or_else(|| refuse("mitosis.initial_model_missing"))?;
        let model = Model::from_retained_snapshot(initial)?;
        let open = |child: &SplitChild| {
            let mut store = HostStore::from_retained_engine(
                NativeEngine::open_in_memory()?,
                model.clone(),
                &child.cell_id,
            )?;
            store.bind("scope", &child.scope)?;
            Ok::<_, CellError>(store)
        };
        let (mut left, mut right) = (open(&plan.left)?, open(&plan.right)?);
        for record in std::iter::once(Ok(first)).chain(records) {
            let record = record?;
            replay(
                &mut left,
                record.clone(),
                PartitionSide::Left,
                &owners,
                &commands,
                &timers,
            )?;
            replay(
                &mut right,
                record,
                PartitionSide::Right,
                &owners,
                &commands,
                &timers,
            )?;
        }
        left.admit_reconstructed_model()?;
        right.admit_reconstructed_model()?;
        Ok((
            HostStore::from_engine_bound(left.conn, left.model, &plan.left.cell_id)?,
            HostStore::from_engine_bound(right.conn, right.model, &plan.right.cell_id)?,
        ))
    })?;
    let evidence = snapshot_receipt(parent, &left, &right)?;
    Ok((left, right, evidence))
}

/// Idempotency keys and declassifications bind to the parent's receipts and
/// cannot move with a partition, so the split fails closed on either. The
/// parent's provisioning request stays with the parent.
fn check_record(record: &crate::export::ExportRecord) -> Result<(), CellError> {
    let batch = &record.batch;
    if batch.idempotency_key.is_some() || record.receipt.body.idempotency_key.is_some() {
        return Err(refuse("mitosis.idempotency_fence"));
    }
    if !batch.marking_declassifications.is_empty() {
        return Err(refuse("mitosis.requires_declassification_evidence"));
    }
    if record.bindings.keys().any(|key| {
        !matches!(
            key.as_str(),
            "scope" | "cell_id" | "cell_identity_format" | "provision"
        )
    }) {
        return Err(refuse("mitosis.unsupported_binding"));
    }
    if batch.quantity.is_some()
        || batch.consumes.is_some()
        || !batch.marking_events.is_empty()
        || record.receipt.body.is_incomplete_atomic_frontier()
    {
        return Err(refuse("mitosis.unsupported_replay"));
    }
    Ok(())
}

fn snapshot_receipt(
    parent: &HostStore,
    left: &HostStore,
    right: &HostStore,
) -> Result<MitosisReceipt, CellError> {
    parent.conn.read_snapshot(|| {
        left.conn.read_snapshot(|| {
            right.conn.read_snapshot(|| {
                receipt(
                    &Image::read(parent)?,
                    &Image::read(left)?,
                    &Image::read(right)?,
                )
            })
        })
    })
}

/// Verify disjointness, completeness and exact definition parity at the
/// recorded heads. Run before applying subsequent child commits.
///
/// # Errors
/// Any difference in identity, frontier, conserved state, or receipt digest.
pub fn verify_mitosis(
    parent: &HostStore,
    left: &HostStore,
    right: &HostStore,
    expected: &MitosisReceipt,
) -> Result<(), CellError> {
    if &snapshot_receipt(parent, left, right)? != expected {
        return Err(refuse("mitosis.receipt_mismatch"));
    }
    Ok(())
}
