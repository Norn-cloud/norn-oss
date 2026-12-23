#![allow(
    dead_code,
    clippy::wildcard_enum_match_arm,
    reason = "shared test fixture; each user takes what it needs"
)]

use norn_cell::engine::{DefaultEngine, SqlEngine};
use norn_cell::{
    CellError, CommitBatch, CommitOutcome, FactWriteRow, HostStore, LinkChange, MAIN_WORLD,
    SqliteCell,
};
use norn_ir::{FactChange, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost, FactKey, FactMutation, FactVersion, FactWrite, LinkKey, LinkMutation,
    LinkWrite, LogicalTime,
};

pub(crate) type Governed<S = DefaultEngine> = SqliteCell<RuntimeValue, JsonObject, JsonObject, S>;

fn unsupported(what: &str) -> CellError {
    CellError::Engine(format!("a governed fixture commit carries no {what}"))
}

pub(crate) fn fact_writes<E, C, I, S: SqlEngine>(
    cell: &SqliteCell<E, C, I, S>,
    rows: &[FactWriteRow],
) -> Result<Vec<FactWrite>, CellError> {
    let reader = cell.owner().read();
    rows.iter()
        .map(|row| {
            let (object_type, key) = row.target();
            let expected = FactVersion(reader.version(MAIN_WORLD, object_type, key)?);
            let mutation = match row {
                FactWriteRow::Put { values, .. } => FactMutation::Put {
                    values: values.clone(),
                },
                FactWriteRow::Delete { .. } => FactMutation::Delete,
            };
            Ok(FactWrite {
                key: FactKey::new(object_type, key),
                expected,
                mutation,
            })
        })
        .collect()
}

fn creates(facts: &[FactChange]) -> Result<Vec<FactWrite>, CellError> {
    facts
        .iter()
        .map(|fact| match fact {
            FactChange::Create {
                object_type,
                key,
                values,
            } => Ok(FactWrite {
                key: FactKey::new(object_type.as_str(), key.as_str()),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: values.clone(),
                },
            }),
            _ => Err(unsupported("fact change but a create")),
        })
        .collect()
}

fn link_writes<E, C, I, S: SqlEngine>(
    cell: &SqliteCell<E, C, I, S>,
    links: &[LinkChange],
) -> Result<Vec<LinkWrite>, CellError> {
    let reader = cell.owner().read();
    links
        .iter()
        .map(|change| {
            let (object_type, link, source, target, target_type, mutation) = match change {
                LinkChange::Add {
                    object_type,
                    link,
                    source,
                    target,
                    values,
                    target_type,
                } => (
                    object_type,
                    link,
                    source,
                    target,
                    target_type,
                    LinkMutation::Add {
                        values: values.clone(),
                    },
                ),
                LinkChange::Remove {
                    object_type,
                    link,
                    source,
                    target,
                    target_type,
                } => (
                    object_type,
                    link,
                    source,
                    target,
                    target_type,
                    LinkMutation::Remove,
                ),
            };
            let target_type = target_type
                .as_deref()
                .ok_or_else(|| unsupported("link without its target's type"))?;
            let expected = FactVersion(reader.link_version(
                MAIN_WORLD,
                object_type,
                link,
                source,
                target_type,
                target,
            )?);
            Ok(LinkWrite {
                key: LinkKey::new(
                    FactKey::new(object_type.as_str(), source.as_str()),
                    link.as_str(),
                    FactKey::new(target_type, target.as_str()),
                ),
                expected,
                mutation,
            })
        })
        .collect()
}

pub(crate) fn commit_on<S: SqlEngine>(
    cell: &mut Governed<S>,
    batch: &CommitBatch,
) -> Result<(), CellError> {
    if batch.world != MAIN_WORLD {
        return Err(unsupported("world but main"));
    }
    if batch.consumes.is_some() || batch.quantity.is_some() || batch.idempotency_key.is_some() {
        return Err(unsupported("delivery, quantity or idempotency key"));
    }
    if !batch.effects.is_empty() {
        return Err(unsupported("effects"));
    }
    let carried = CommitBatch {
        world: batch.world.clone(),
        scope: batch.scope.clone(),
        logical_time: batch.logical_time,
        writes: batch.writes.clone(),
        facts: batch.facts.clone(),
        links: batch.links.clone(),
        events: batch.events.clone(),
        marking_reads: batch.marking_reads.clone(),
        ..CommitBatch::default()
    };
    if &carried != batch {
        return Err(unsupported("marking input but plain reads"));
    }
    let mut writes = fact_writes(cell, &batch.writes)?;
    writes.extend(creates(&batch.facts)?);
    let links = link_writes(cell, &batch.links)?;
    cell.advance_to(LogicalTime::from_millis(batch.logical_time));
    cell.commit(CellCommit {
        reads: batch.marking_reads.clone(),
        writes,
        links,
        events: batch.events.clone(),
        ..CellCommit::empty()
    })
    .map(|_receipt| ())
    .map_err(|refusal| CellError::Engine(format!("the kernel refused the fixture: {refusal:?}")))
}

pub(crate) fn commit_owned<S: SqlEngine>(
    store: HostStore<S>,
    batch: &CommitBatch,
) -> Result<(HostStore<S>, CommitOutcome), CellError> {
    let mut cell = Governed::new(store, batch.scope.clone(), |command| {
        command.payload.clone()
    })?;
    commit_on(&mut cell, batch)?;
    let store = cell.into_store();
    let receipt = store
        .read()
        .receipts()?
        .pop()
        .ok_or_else(|| CellError::Engine("a governed commit records a receipt".to_owned()))?;
    Ok((store, CommitOutcome::Committed(receipt)))
}

pub(crate) fn commit(
    store: &mut HostStore,
    batch: &CommitBatch,
) -> Result<CommitOutcome, CellError> {
    let placeholder = HostStore::open_in_memory(store.model().clone())?;
    let (owned, outcome) = commit_owned(std::mem::replace(store, placeholder), batch)?;
    *store = owned;
    Ok(outcome)
}

pub(crate) trait GovernedCommit {
    fn commit(&mut self, batch: &CommitBatch) -> Result<CommitOutcome, CellError>;
}

impl GovernedCommit for HostStore {
    fn commit(&mut self, batch: &CommitBatch) -> Result<CommitOutcome, CellError> {
        commit(self, batch)
    }
}
