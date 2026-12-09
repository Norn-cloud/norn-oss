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
use norn_kernel::{CellCommit, CommitError, FactKey, FactVersion};

use super::version_of;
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
