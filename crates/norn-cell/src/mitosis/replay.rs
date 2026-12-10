use std::collections::BTreeSet;

use norn_ir::FactChange;
use norn_kernel::FactKey;

use super::{Assigned, Owners, PartitionSide, refuse};
use crate::engine::NativeEngine;
use crate::export::ExportRecord;
use crate::{
    CellError, CellStore, CommitBatch, EffectRow, LinkChange, PendingCommand, PendingTimer,
};

fn owner(
    store: &CellStore<NativeEngine>,
    owners: &Owners,
    ty: &str,
    key: &str,
) -> Result<PartitionSide, CellError> {
    let root = store.read().root_type(ty)?;
    owners
        .get(&FactKey::new(root, key))
        .copied()
        .ok_or_else(|| refuse("mitosis.fact_owner_missing"))
}

fn link_owner(
    store: &CellStore<NativeEngine>,
    owners: &Owners,
    change: &LinkChange,
) -> Result<PartitionSide, CellError> {
    let (ty, link, source, target, target_type) = match change {
        LinkChange::Add {
            object_type,
            link,
            source,
            target,
            target_type,
            ..
        }
        | LinkChange::Remove {
            object_type,
            link,
            source,
            target,
            target_type,
        } => (object_type, link, source, target, target_type),
    };
    let schema = store.model().schema();
    let declaration = store
        .model()
        .chain(ty)?
        .iter()
        .find_map(|ty| schema.link_table(ty, link))
        .ok_or_else(|| refuse("mitosis.link_type_missing"))?;
    let target_type = target_type
        .as_deref()
        .unwrap_or(declaration.target.as_str());
    let from = owner(store, owners, ty, source)?;
    if from != owner(store, owners, target_type, target)? {
        return Err(refuse("mitosis.cross_boundary_link"));
    }
    Ok(from)
}

fn retain<T>(
    items: &mut Vec<T>,
    mut keep: impl FnMut(&T) -> Result<bool, CellError>,
) -> Result<(), CellError> {
    let mut selected = Vec::new();
    for item in std::mem::take(items) {
        if keep(&item)? {
            selected.push(item);
        }
    }
    *items = selected;
    Ok(())
}

/// Ledger event payloads have no typed partition owner. Replay creates new
/// authenticated receipts without copying opaque event payloads.
pub(super) fn replay(
    child: &mut CellStore<NativeEngine>,
    mut record: ExportRecord,
    side: PartitionSide,
    owners: &Owners,
    commands: &Assigned<'_, PendingCommand>,
    timers: &Assigned<'_, PendingTimer>,
) -> Result<(), CellError> {
    if record.definition_install.is_some() {
        child.install_retained_definitions(&record)?;
        return Ok(());
    }
    let seq = record.receipt.body.commit_seq;
    let batch = &mut record.batch;
    let mut elsewhere = BTreeSet::new();
    for write in &batch.writes {
        let (ty, key) = write.target();
        if owner(child, owners, ty, key)? != side {
            elsewhere.insert((child.read().root_type(ty)?.to_owned(), key.to_owned()));
        }
    }
    retain_lineage(child, owners, batch, side, &elsewhere)?;
    retain(&mut batch.writes, |write| {
        let (ty, key) = write.target();
        Ok(owner(child, owners, ty, key)? == side)
    })?;
    retain(&mut batch.facts, |fact| {
        let (ty, key) = match fact {
            FactChange::Create {
                object_type, key, ..
            }
            | FactChange::Set {
                object_type, key, ..
            }
            | FactChange::Delete { object_type, key }
            | FactChange::Transition {
                object_type, key, ..
            } => (object_type, key),
        };
        Ok(owner(child, owners, ty.as_str(), key)? == side)
    })?;
    retain(&mut batch.links, |link| {
        Ok(link_owner(child, owners, link)? == side)
    })?;
    batch.effects.retain_mut(|effect| match effect {
        EffectRow::Enqueue { command } => {
            commands
                .get(command.command_id.as_str())
                .is_some_and(|(owner, row)| {
                    command.enqueue_position = None;
                    if *owner == side && row.commit_seq == seq && row.command == *command {
                        command.enqueue_position = Some(row.position);
                        true
                    } else {
                        false
                    }
                })
        }
        EffectRow::Schedule { timer } => {
            timers
                .get(timer.timer_id.as_str())
                .is_some_and(|(owner, row)| {
                    *owner == side && row.commit_seq == seq && row.timer == *timer
                })
        }
        EffectRow::CancelTimer { .. }
        | EffectRow::ClaimPerform { .. }
        | EffectRow::ReconcileOutbox { .. }
        | EffectRow::RecordCompensation { .. }
        | EffectRow::RecordLateOutcome { .. } => false,
    });
    if batch.writes.is_empty()
        && batch.facts.is_empty()
        && batch.links.is_empty()
        && batch.effects.is_empty()
    {
        *batch = CommitBatch {
            scope: std::mem::take(&mut batch.scope),
            world: std::mem::take(&mut batch.world),
            logical_time: batch.logical_time,
            ..CommitBatch::default()
        };
    } else {
        check_read_owners(child, owners, batch, side)?;
    }
    batch.events.clear();
    child.commit_retained_batch(&record)?;
    Ok(())
}

/// Keep the per-destination lineage this side owns. Each written property's
/// operands must share its destination's side. A value pin names only its
/// own written destination, so pins on the other side's writes drop out.
fn retain_lineage(
    child: &CellStore<NativeEngine>,
    owners: &Owners,
    batch: &mut CommitBatch,
    side: PartitionSide,
    elsewhere: &BTreeSet<(String, String)>,
) -> Result<(), CellError> {
    let of = |key: &FactKey| owner(child, owners, key.object_type.as_str(), &key.key);
    retain(&mut batch.marking_write_reads, |(target, _, reads)| {
        let destination = of(target)?;
        for (read, _) in reads {
            if of(&read.key)? != destination {
                return Err(refuse("mitosis.cross_boundary_lineage"));
            }
        }
        Ok(destination == side)
    })?;
    retain(&mut batch.marking_derived_properties, |(key, _)| {
        Ok(of(key)? == side)
    })?;
    retain(&mut batch.marking_value_reads, |read| {
        let root = child
            .read()
            .root_type(read.key.object_type.as_str())?
            .to_owned();
        Ok(of(&read.key)? == side || !elsewhere.contains(&(root, read.key.key.clone())))
    })
}

fn check_read_owners(
    child: &CellStore<NativeEngine>,
    owners: &Owners,
    batch: &CommitBatch,
    side: PartitionSide,
) -> Result<(), CellError> {
    if !batch.marking_predicate_reads.is_empty() {
        return Err(refuse("mitosis.cross_boundary_lineage"));
    }
    let reads = batch
        .marking_reads
        .iter()
        .chain(&batch.marking_reference_reads)
        .chain(&batch.marking_historical_reads)
        .chain(&batch.marking_value_reads)
        .chain(
            batch
                .marking_occurrence_reads
                .as_deref()
                .unwrap_or_default(),
        )
        .chain(batch.marking_property_reads.iter().map(|(read, _)| read))
        .chain(
            batch
                .marking_write_reads
                .iter()
                .flat_map(|(_, _, reads)| reads.iter().map(|(read, _)| read)),
        );
    for read in reads {
        if owner(child, owners, read.key.object_type.as_str(), &read.key.key)? != side {
            return Err(refuse("mitosis.cross_boundary_lineage"));
        }
    }
    for key in batch
        .marking_derived_properties
        .iter()
        .map(|(key, _)| key)
        .chain(batch.marking_write_reads.iter().map(|(key, _, _)| key))
    {
        if owner(child, owners, key.object_type.as_str(), &key.key)? != side {
            return Err(refuse("mitosis.cross_boundary_lineage"));
        }
    }
    Ok(())
}
