use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;
use norn_ir::entity_v2::lifecycle::{Lifecycle, Transition};
use norn_ir::v2::claims::{BindingMode, ClaimRef};
use norn_kernel::action_commit::v2_claims::ClaimFence;
use norn_kernel::action_commit::v2_exec::claim_key;
use norn_kernel::{
    CellCommit, CellHost, CommitError, CommitModel, FactEvent, FactKey, FactMutation, FactVersion,
    FactWrite,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{SqliteCell, version_of};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::read::HostReader;

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: Serialize + 'static,
    C: Serialize + DeserializeOwned,
    I: Serialize + DeserializeOwned,
{
    pub fn lifecycle_events(&self, writes: &[FactWrite]) -> Result<Vec<FactEvent>, CellError> {
        let model = self.owner().model();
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
        let catalog = self.owner().model().action_catalog();
        let model = CommitModel::new(&catalog);
        let mut consumed = BTreeSet::new();
        for key in keys {
            let canonical = model.canonical(key);
            let claim = ClaimRef {
                object_type: canonical.object_type,
                object_id: canonical.key,
            };
            for member in catalog.storage_family(&key.object_type) {
                let candidate = ClaimRef {
                    object_type: member,
                    object_id: claim.object_id.clone(),
                };
                if self.load(&claim_key(&candidate))?.exists() {
                    consumed.insert(claim);
                    break;
                }
            }
        }
        Ok(consumed)
    }
}

fn step<'a>(lifecycle: &'a Lifecycle, from: &str, to: &str) -> Option<&'a Transition> {
    lifecycle
        .transitions
        .iter()
        .find(|step| step.to == to && step.from.iter().any(|source| source == from))
}

pub(crate) fn hold_claim_fences<S: SqlEngine, E, C, I>(
    reader: &HostReader<'_, S>,
    commit: &CellCommit<E, C, I>,
    fences: &[ClaimFence],
) -> Result<(), CommitError<CellError>> {
    let catalog = reader.model().action_catalog();
    let model = CommitModel::new(&catalog);
    let written: BTreeMap<FactKey, FactVersion> = commit
        .writes
        .iter()
        .rev()
        .map(|write| (model.canonical(&write.key), write.expected))
        .collect();
    for fence in fences {
        let key = model.canonical(&FactKey {
            object_type: fence.claim.object_type.clone(),
            key: fence.claim.object_id.clone(),
        });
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
