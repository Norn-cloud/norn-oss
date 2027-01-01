use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_ir::v2::claims::ClaimDelta;
use norn_ir::v2::core::ReadPath;

use super::replay_core::{
    AuthorizedCall, SourceCheck, check_publication_sources, reusable_source_version,
    same_authorized_call,
};
use super::{ActionCallRecord, call_identity};
use crate::action_commit::ACTION_CALL_TYPE;
use crate::action_commit::v2_exec::claim_key;
use crate::action_commit::v2_exec::resolve::VacantSlot;
use crate::cell_host::{CellCommit, CommitError, FactKey, FactMutation, FactVersion, FactWrite};
use crate::commit::KeyScope;

#[derive(PartialEq, Eq)]
pub(in crate::action_commit) struct Publication {
    record: ActionCallRecord,
    slot: String,
    claims: BTreeSet<String>,
    sources: Vec<(FactKey, u64)>,
}

impl fmt::Debug for Publication {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Publication")
            .finish_non_exhaustive()
    }
}

fn identity<'a>(record: &'a ActionCallRecord, slot: &'a str) -> AuthorizedCall<'a> {
    AuthorizedCall {
        identity: call_identity(record),
        slot,
        turn: &record.turn,
        artifact: record.action_artifact_id(),
        version: record.action_version(),
    }
}

impl Publication {
    pub(super) fn capture(
        record: &ActionCallRecord,
        slot: &VacantSlot<'_>,
        delta: &ClaimDelta,
        rows: &BTreeMap<ReadPath, (FactKey, FactVersion)>,
        types: KeyScope<'_>,
    ) -> Option<Box<Self>> {
        if !slot.holds(record) {
            return None;
        }
        let sources = rows
            .values()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|(key, version)| (key.clone(), version.0))
            .collect();
        let claims = delta
            .consume
            .iter()
            .map(|claim| Some(claim_key(&types.try_canonical_claim(claim)?).key))
            .collect::<Option<BTreeSet<String>>>()?;
        Some(Box::new(Self {
            record: record.clone(),
            slot: slot.key().key.clone(),
            claims,
            sources,
        }))
    }

    fn matches_slot(&self, writes: &[FactWrite]) -> bool {
        let calls = writes
            .iter()
            .filter(|write| write.key.object_type.as_str() == ACTION_CALL_TYPE);
        let Some(write) = calls.clone().find(|call| call.key.key == self.slot) else {
            return false;
        };
        let FactMutation::Put { values } = &write.mutation else {
            return false;
        };
        let mut keys = BTreeSet::new();
        for call in calls {
            if call.expected != FactVersion::ABSENT
                || call.mutation != write.mutation
                || !keys.insert(call.key.key.as_str())
            {
                return false;
            }
        }
        if !keys.remove(self.slot.as_str())
            || !keys.into_iter().eq(self.claims.iter().map(String::as_str))
        {
            return false;
        }
        let Some(submitted) = ActionCallRecord::from_values(values) else {
            return false;
        };
        let digest = |record: &ActionCallRecord| {
            norn_ir::canonical::canonical_json_exact_of(&record.input)
                .map(|bytes| norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes))
        };
        let (Ok(approved), Ok(incoming)) = (digest(&self.record), digest(&submitted)) else {
            return false;
        };
        self.record.effective_input == submitted.effective_input
            && self.record.principal_inputs == submitted.principal_inputs
            && same_authorized_call(
                &identity(&self.record, &self.slot),
                &identity(&submitted, &write.key.key),
                (&approved, &incoming),
            )
    }

    pub(in crate::action_commit) fn check<E, C, T, X>(
        &self,
        commit: &CellCommit<E, C, T>,
        mut version: impl FnMut(&FactKey) -> Result<FactVersion, CommitError<X>>,
    ) -> Result<(), CommitError<X>> {
        if !self.matches_slot(&commit.writes) {
            return Err(CommitError::ObservationAuthorization);
        }
        let compared: BTreeMap<_, _> = commit
            .reads
            .iter()
            .map(|read| (&read.key, read.expected))
            .chain(
                commit
                    .writes
                    .iter()
                    .map(|write| (&write.key, write.expected)),
            )
            .collect();
        let mut observed = Vec::with_capacity(self.sources.len());
        for (key, expected) in &self.sources {
            let staged = compared.get(key).map(|version| version.0);
            let current = match reusable_source_version(*expected, staged) {
                Some(held) => held,
                None => version(key)?.0,
            };
            observed.push(current);
        }
        match check_publication_sources(&self.sources, &observed) {
            SourceCheck::Current => Ok(()),
            SourceCheck::Incomplete => Err(CommitError::ObservationAuthorization),
            SourceCheck::Changed(index, expected, actual) => {
                let (key, _) = self
                    .sources
                    .get(index)
                    .ok_or(CommitError::ObservationAuthorization)?;
                Err(CommitError::Conflict {
                    key: key.clone(),
                    expected: FactVersion(expected),
                    current: FactVersion(actual),
                })
            }
        }
    }
}
