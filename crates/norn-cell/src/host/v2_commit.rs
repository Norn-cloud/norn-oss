//! v2 commits: the claim fences a v2 admission returns ride the commit's own
//! SQLite transaction as compare-and-swap expectations on each claimed key's
//! retained high-water version.
//!
//! The store never reuses a version: a deleted row keeps its high-water
//! version, so a produce fence (expected version 0) refuses any key ever
//! written, and a consumed claim never comes back by delete and recreate. A
//! consume or produce fence must be the commit's own write of that key at the
//! fenced version, so the commit moves the version every later fence reads; a
//! pin fence must leave its key unwritten.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;
use norn_ir::entity_v2::lifecycle::{Lifecycle, Transition};
use norn_ir::v2::claims::{BindingMode, ClaimRef};
use norn_kernel::action_commit::v2_claims::ClaimFence;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost, CommitError, FactEvent, FactKey, FactMutation, FactVersion, FactWrite,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{SqliteCell, version_of};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::read::StoreReader;

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: Serialize + 'static,
    C: Serialize + DeserializeOwned,
    I: Serialize + DeserializeOwned,
{
    pub fn ends_claim(&self, object_type: &str, values: &JsonObject) -> Result<bool, CellError> {
        for (property, value) in values {
            if let RuntimeValue::String(state) = value
                && let Some(lifecycle) = self.store().model().lifecycle(object_type, property)?
                && ends(lifecycle, state)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn lifecycle_events(&self, writes: &[FactWrite]) -> Result<Vec<FactEvent>, CellError> {
        let model = self.store().model();
        let mut events = Vec::new();
        for write in writes {
            let FactMutation::Put { values } = &write.mutation else {
                continue;
            };
            let Some(stored) = self.load(&write.key)?.values else {
                continue;
            };
            for (property, value) in values {
                let (Some(RuntimeValue::String(from)), RuntimeValue::String(to)) =
                    (stored.get(property), value)
                else {
                    continue;
                };
                let object_type = write.key.object_type.as_str();
                let Some(lifecycle) = model
                    .lifecycle(object_type, property)?
                    .filter(|_| from != to)
                else {
                    continue;
                };
                let step =
                    step(lifecycle, from, to).ok_or_else(|| CellError::TransitionNotAllowed {
                        transition: format!("{from} -> {to}"),
                        state: from.clone(),
                    })?;
                events.push(FactEvent::Transitioned {
                    key: write.key.clone(),
                    lifecycle: lifecycle.property.clone(),
                    transition: step.id.clone(),
                    from: from.clone(),
                    to: to.clone(),
                });
            }
        }
        Ok(events)
    }

    pub fn consumed_claims(&self, keys: &[FactKey]) -> Result<BTreeSet<ClaimRef>, CellError> {
        let mut consumed = BTreeSet::new();
        for key in keys {
            if let Some(values) = self.load(key)?.values
                && self.ends_claim(key.object_type.as_str(), &values)?
            {
                consumed.insert(ClaimRef {
                    object_type: key.object_type.clone(),
                    object_id: key.key.clone(),
                });
            }
        }
        Ok(consumed)
    }
}

fn ends(lifecycle: &Lifecycle, state: &str) -> bool {
    lifecycle.terminal.iter().any(|terminal| terminal == state)
}

fn step<'a>(lifecycle: &'a Lifecycle, from: &str, to: &str) -> Option<&'a Transition> {
    lifecycle
        .transitions
        .iter()
        .find(|step| step.to == to && step.from.iter().any(|source| source == from))
}

/// Hold every fence against the committed high-water versions `reader` sees
/// inside the commit transaction, and against the commit's own writes.
///
/// # Errors
/// [`CommitError::Conflict`] naming the first fenced key whose committed
/// version or own write differs from its fence, or a store read failure.
pub(crate) fn hold_claim_fences<S: SqlEngine, E, C, I>(
    reader: &StoreReader<'_, S>,
    commit: &CellCommit<E, C, I>,
    fences: &[ClaimFence],
) -> Result<(), CommitError<CellError>> {
    let written: BTreeMap<&FactKey, FactVersion> = commit
        .writes
        .iter()
        .rev()
        .map(|write| (&write.key, write.expected))
        .collect();
    for fence in fences {
        let key = FactKey {
            object_type: fence.claim.object_type.clone(),
            key: fence.claim.object_id.clone(),
        };
        let expected = FactVersion(fence.expected_version);
        let current = version_of(reader, &key).map_err(CommitError::Host)?;
        let held = match fence.mode {
            BindingMode::Consume | BindingMode::Produce => written.get(&key) == Some(&expected),
            BindingMode::Pin => !written.contains_key(&key),
        };
        if current != expected || !held {
            return Err(CommitError::Conflict {
                key,
                expected,
                current,
            });
        }
    }
    Ok(())
}
