//! Action authority fence: a governed action commits only at the definitions
//! version that supplied its authority.

use std::sync::{Arc, Mutex};

use norn_kernel::{CellCommit, CommitError, CommitReceipt, DueTimer};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::SqliteCell;
use crate::engine::SqlEngine;
use crate::error::CellError;

struct ActionDefinitionsGuard {
    slot: Arc<Mutex<Option<u64>>>,
    previous: Option<u64>,
}

impl Drop for ActionDefinitionsGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = self.previous;
        }
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S> {
    /// Run an action under the definitions version that supplied its authority.
    /// Every commit in `run` rechecks this version inside its write transaction,
    /// including retries. The fence is restored on return or unwind.
    ///
    /// # Errors
    /// A poisoned fence or an incompatible nested definitions fence.
    pub fn with_definitions_version<T>(
        &mut self,
        expected: u64,
        run: impl FnOnce(&mut Self) -> T,
    ) -> Result<T, CellError> {
        let slot = Arc::clone(&self.store.action_definitions_version);
        let previous = {
            let mut active = slot.lock().map_err(|error| {
                CellError::Engine(format!("action definitions fence poisoned: {error}"))
            })?;
            if active.is_some_and(|version| version != expected) {
                return Err(CellError::DefinitionVersionConflict {
                    expected: Some(expected),
                    actual: *active,
                });
            }
            active.replace(expected)
        };
        let _guard = ActionDefinitionsGuard { slot, previous };
        Ok(run(self))
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: Serialize + 'static,
    C: Serialize + DeserializeOwned,
    I: Serialize + DeserializeOwned,
{
    /// Record a refused timer and consume its incarnation only while the
    /// entire ledger is still at the head observed before evaluating the guard.
    ///
    /// # Errors
    /// A concurrent change, a superseded timer, or a store failure.
    pub fn commit_timer_refusal(
        &mut self,
        due: &DueTimer<I>,
        head: u64,
        action: &str,
        code: &str,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let event = norn_ir::runtime::encode(&serde_json::json!({
            "type": "norn.action.timer.refused/v1",
            "timer": due.timer.id.0,
            "incarnation": due.incarnation.0,
            "action": action,
            "code": code,
        }))
        .map_err(|error| CommitError::Host(CellError::Encoding(error)))?;
        let mut options = super::CommitOptions::default();
        options.attachments.bookkeeping = Some((event, Some(head)));
        self.commit_admitted(
            CellCommit {
                consumes: Some(due.consumed()),
                ..CellCommit::empty()
            },
            options,
        )
    }
}
