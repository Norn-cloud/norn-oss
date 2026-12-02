//! Action authority fence: a governed action commits only at the definitions
//! version that supplied its authority.

use std::sync::{Arc, Mutex};

use super::SqliteCell;
use crate::engine::SqlEngine;
use crate::error::CellError;

struct ActionDefinitionsGuard {
    slot: Arc<Mutex<Option<u64>>>,
    previous: Option<u64>,
}

impl Drop for ActionDefinitionsGuard {
    fn drop(&mut self) {
        // Poisoning still fails closed at the commit boundary.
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
