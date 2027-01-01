use http::StatusCode;
use norn_cell::{
    BackfillActionCall, CellError, InstalledDefinitionInput, InstalledDefinitionSet, Model,
    engine::SqlEngine,
};

use super::{DevHost, check_reopens, serves_actions};
use crate::{
    authz::{AccessRequest, KernelAuthorizer, Operation},
    refusal::Refusal,
};

impl<E: SqlEngine> DevHost<E> {
    pub fn install_definitions_with_backfill(
        &self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        backfill: &[BackfillActionCall],
    ) -> Result<InstalledDefinitionSet, Refusal> {
        let _epoch = self.definition_write()?;
        let mut cell = self.cell()?;
        check_reopens(
            &candidate_model,
            &input.canonical_set,
            serves_actions(cell.owner().model()),
        )?;
        let candidate_types: Vec<norn_ir::ObjectTypeDef> =
            candidate_model.object_types().cloned().collect();
        self.authorizer.admits_model(&candidate_types)?;
        self.timers.admit(&input.canonical_set)?;
        for call in backfill {
            self.scope.admit(
                call.scope.get("orgId").map(String::as_str),
                call.scope.get("environmentId").map(String::as_str),
            )?;
            let actor = (!call.actor.trim().is_empty()).then_some(call.actor.as_str());
            self.authorizer.authorize(&AccessRequest {
                scope: &self.scope,
                actor,
                operation: Operation::CallAction(call.action_id.clone()),
            })?;
        }
        let mut checked;
        let input = if self.pack_seal.is_some() {
            checked = input.clone();
            self.enforce_pack_seal(cell.owner(), &mut checked, expected_version)?;
            &checked
        } else {
            Self::check_seal_fields(input)?;
            input
        };
        let installed = cell
            .install_definitions_with_backfill(
                candidate_model,
                input,
                expected_version,
                backfill,
                &KernelAuthorizer(self.authorizer.as_ref(), &self.scope, None, None),
            )
            .map_err(map_install_error)?;
        self.model_changed(&cell);
        Ok(installed)
    }
}

pub(super) fn map_install_error(error: CellError) -> Refusal {
    if let Some(refusal) = crate::cell_definitions::live_law_refusal(&error) {
        return refusal;
    }
    if let Some(limit) = error.payload_limit() {
        return crate::cell_definitions::too_large(limit);
    }
    if matches!(
        error,
        CellError::ComputeRefused(
            norn_cell::promotion::NEEDS_APPROVAL
                | norn_cell::promotion::NEEDS_FRESH_REVIEW
                | norn_cell::promotion::CHANGE_CLOSED
                | norn_cell::promotion::UNKNOWN_CHANGE
        )
    ) {
        return crate::definition_changes::told(&error);
    }
    if matches!(error, CellError::DefinitionSnapshotConflict) {
        return crate::cell_definitions::stale_snapshot();
    }
    if let CellError::RetainedDefinitionConflict {
        id,
        expected,
        actual,
    } = &error
    {
        return Refusal::new(
            StatusCode::CONFLICT,
            "defs.stale",
            "an approval changed since this revision was planned",
            format!("{id} was planned at revision {expected:?}, the cell has {actual:?}; re-plan"),
        );
    }
    if let CellError::DefinitionVersionConflict { expected, actual } = &error {
        return Refusal::new(
            StatusCode::CONFLICT,
            "defs.stale",
            "the definitions changed since this revision was planned",
            format!(
                "planned against {expected:?}, the cell is at {actual:?}; re-plan against the active revision"
            ),
        );
    }
    if let CellError::DefinitionMigrationRefused(reason) = &error {
        return Refusal::new(
            StatusCode::CONFLICT,
            crate::cell_definitions::codes::MIGRATION_REFUSED,
            "the candidate definitions cannot carry the cell's live data",
            reason.clone(),
        );
    }
    if matches!(error, CellError::LastKeeper) {
        return Refusal::from_cell_error(&error);
    }
    Refusal::host(error)
}
