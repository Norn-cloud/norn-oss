#![doc = " Backfill action call type for definition installation compatibility."]

use std::collections::BTreeMap;

use norn_kernel::cell_host::JsonObject;
use norn_kernel::{ActionAuthorizer, FactEvent};

use crate::engine::SqlEngine;
use crate::{CellError, InstalledDefinitionInput, InstalledDefinitionSet, Model, SqliteCell};

macro_rules! backfill_types { ($($item:item)*) => {$($item)*}; }

backfill_types! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct BackfillActionCall {
        pub action_id: String, pub actor: String, pub scope: BTreeMap<String, String>,
        pub input: JsonObject, pub idempotency_key: String,
    }
}

impl<S: SqlEngine> SqliteCell<FactEvent, JsonObject, JsonObject, S> {
    pub fn install_definitions_with_backfill(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        backfill: &[BackfillActionCall],
        _authorizer: &dyn ActionAuthorizer,
    ) -> Result<InstalledDefinitionSet, CellError> {
        if !backfill.is_empty() {
            return Err(CellError::DefinitionMigrationRefused(
                "legacy v1 live-data backfill actions are removed".to_owned(),
            ));
        }
        self.install_definitions(candidate_model, input.clone(), expected_version)
    }
}
