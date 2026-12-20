use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;
use norn_ir::entity_v2::lifecycle::{Lifecycle, Transition};
use norn_ir::v2::claims::ClaimRef;
use norn_kernel::action_commit::v2_claims::{ClaimFence, claim_fence_held};
use norn_kernel::action_commit::v2_exec::legacy_family_claim_keys;
use norn_kernel::{
    CanonicalKey, CellCommit, CellHost, CommitError, CommitModel, FactEvent, FactKey, FactMutation,
    FactVersion, FactWrite,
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
            let canonical = model.canonical_key(key);
            for candidate_key in legacy_family_claim_keys(&catalog, &canonical) {
                if self.load(&candidate_key)?.exists() {
                    consumed.insert(canonical.into_claim_ref());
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
    let written: BTreeMap<CanonicalKey, FactVersion> = commit
        .writes
        .iter()
        .rev()
        .map(|write| (model.canonical_key(&write.key), write.expected))
        .collect();
    for fence in fences {
        let key = model.canonical_claim(&fence.claim);
        let expected = FactVersion(fence.expected_version);
        let current = version_of(reader, key.as_fact_key()).map_err(CommitError::Host)?;
        let held = claim_fence_held(&written, &key, fence.mode, expected);
        if current != expected || !held {
            return Err(CommitError::Conflict {
                key: key.into_fact_key(),
                expected,
                current,
            });
        }
    }
    Ok(())
}
