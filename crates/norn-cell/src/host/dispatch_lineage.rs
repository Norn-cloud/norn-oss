//! Trusted lineage of a Function dispatch: the exact dispatch-state
//! snapshot its enqueue record committed.

use norn_kernel::{FactKey, FactVersion};

use super::SqliteCell;
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::store::{EffectRow, FactWriteRow, MAIN_WORLD};

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S> {
    pub(super) fn dispatch_lineage(
        &self,
        pending: &crate::read::PendingCommand,
        reads: &mut Vec<norn_kernel::FactExpectation>,
        events: &mut Vec<u64>,
    ) -> Result<(), CellError> {
        let Some(record) = self.store.local_export_record(pending.commit_seq)? else {
            events.push(0);
            return Ok(());
        };
        let batch = record.batch;
        if batch.world != MAIN_WORLD || batch.scope != self.scope
            || !batch.effects.iter().any(|effect| {
                matches!(effect, EffectRow::Enqueue { command } if command == &pending.command)
            })
        {
            return Err(CellError::HistoricalValueUnproven(
                "Function dispatch does not match its trusted enqueue record".to_owned(),
            ));
        }
        let state_key = FactKey::new(
            crate::function_receipt::FUNCTION_COMMAND_TYPE,
            pending.command.command_id.as_str(),
        );
        let state = batch.writes.iter().find_map(|write| match write {
            FactWriteRow::Put {
                object_type,
                key,
                values,
            } if object_type == state_key.object_type.as_str() && key == &state_key.key => {
                values.get("state").and_then(|value| {
                    norn_ir::runtime::decode::<norn_kernel::result_reconciliation::CommandState>(
                        value,
                    )
                    .ok()
                })
            }
            FactWriteRow::Put { .. } | FactWriteRow::Delete { .. } => None,
        });
        if state.is_none_or(|state| {
            state.generation.0 != pending.command.generation
                || state.cancelled
                || state.accepted.is_some()
        }) {
            return Err(CellError::HistoricalValueUnproven(
                "Function enqueue lacks its exact dispatch-state snapshot".to_owned(),
            ));
        }
        let version = record
            .receipt
            .body
            .written
            .iter()
            .find(|row| {
                row.object_type == state_key.object_type.as_str() && row.key == state_key.key
            })
            .map(|row| row.version)
            .ok_or_else(|| {
                CellError::HistoricalValueUnproven(
                    "Function dispatch state lacks its committed version".to_owned(),
                )
            })?;
        reads.push(norn_kernel::FactExpectation {
            key: state_key,
            expected: FactVersion(version),
        });
        events.extend(batch.marking_events);
        Ok(())
    }
}
