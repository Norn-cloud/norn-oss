use norn_kernel::FactEvent;
use norn_kernel::cell_host::JsonObject;

use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::host::SqliteCell;
use crate::model::Model;
use crate::store::{CommitBatch, InstalledDefinitionInput, MAIN_WORLD, definition_event};

pub(super) fn check_fork_precondition<S: SqlEngine>(
    cell: &SqliteCell<FactEvent, JsonObject, JsonObject, S>,
    actual_version: Option<u64>,
) -> Result<(), CellError> {
    if let Some(pre) = cell.store.commit_precondition.borrow().as_ref() {
        if actual_version != pre.expected_definitions_version {
            return Err(CellError::ForkMergeRefused {
                reason: Box::new(crate::fork_merge::ForkMergeRefusalReason::ReplayRejected {
                    action_id: String::new(),
                    idempotency_key: String::new(),
                    code: "core.world.definition_mismatch".to_owned(),
                    detail: format!(
                        "active definitions version moved from {:?} to {:?} before commit",
                        pre.expected_definitions_version, actual_version
                    ),
                }),
            });
        }
        let tx_head = crate::fork::copied_head(&cell.store.conn, &cell.store.model)?;
        if tx_head != (pre.expected_head.commits, pre.expected_head.hash.clone()) {
            return Err(CellError::ForkMergeRefused {
                reason: Box::new(crate::fork_merge::ForkMergeRefusalReason::ReplayRejected {
                    action_id: String::new(),
                    idempotency_key: String::new(),
                    code: "core.world.main_moved".to_owned(),
                    detail: format!(
                        "main head moved from commit {} to {} before commit",
                        pre.expected_head.commits, tx_head.0
                    ),
                }),
            });
        }
    }
    Ok(())
}

pub(super) fn prepare_install_batch<S: SqlEngine>(
    cell: &SqliteCell<FactEvent, JsonObject, JsonObject, S>,
    candidate_model: &Model,
    input: &InstalledDefinitionInput,
    actual_version: Option<u64>,
    version: u64,
    quantity: Option<crate::store::QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>,
) -> Result<
    (
        CommitBatch,
        Option<norn_ir::RuntimeValue>,
        Option<crate::quantity::FormatBoundary>,
    ),
    CellError,
> {
    let def_event = definition_event(
        version,
        actual_version,
        &input.receipt_sha256,
        &input.registry,
        &input.diff,
        input.readmission.as_ref(),
    )?;
    let mut batch = CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: cell.scope.clone(),
        logical_time: input.installed_at,
        events: vec![def_event],
        ..CommitBatch::default()
    };
    crate::quantity::install::attach(&mut batch, quantity, version);
    let quantity_input = crate::quantity::install::pin_retry_input(&mut batch, version)?;
    let boundary = crate::quantity::admission_boundary(
        &cell.store.conn,
        cell.store.quantity_boundary_cached(),
    )?;
    let (admitted, new_boundary) = crate::quantity::admit_events(
        &cell.store.conn,
        candidate_model,
        std::borrow::Cow::Owned(batch),
        boundary,
        None,
    )?;
    Ok((admitted.into_owned(), quantity_input, new_boundary))
}
