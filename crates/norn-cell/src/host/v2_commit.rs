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

use std::collections::BTreeMap;

use norn_ir::v2::claims::BindingMode;
use norn_kernel::action_commit::v2_claims::ClaimFence;
use norn_kernel::action_commit::v2_commit::V2Admitted;
use norn_kernel::{CellCommit, CommitError, CommitReceipt, FactKey, FactVersion};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{CommitOptions, SqliteCell, version_of};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::read::StoreReader;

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

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: Serialize + 'static,
    C: Serialize + DeserializeOwned,
    I: Serialize + DeserializeOwned,
{
    /// Commit a turn [`norn_kernel::action_commit::v2_commit::check_v2_commit`]
    /// admitted, holding every claim fence of `admitted` in the same
    /// transaction as the commit's writes. A refused fence writes nothing; the
    /// caller re-runs the v2 checks, whose idempotent replay answers a retry
    /// that lost the race to its own earlier commit.
    ///
    /// # Errors
    /// [`CommitError::Conflict`] for a fence the committed state no longer
    /// holds, otherwise the ordinary commit refusals.
    pub fn commit_v2(
        &mut self,
        commit: CellCommit<E, C, I>,
        admitted: &V2Admitted,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_admitted(
            commit,
            CommitOptions {
                claim_fences: &admitted.fences,
                ..Default::default()
            },
        )
    }
}
