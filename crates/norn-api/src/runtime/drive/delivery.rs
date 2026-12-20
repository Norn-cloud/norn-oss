use norn_cell::ClaimOutcome;
use norn_ir::canonical::{HashProfile, canonical_json_of};
use norn_ir::v2::connector_function::CONNECTOR_COMMAND_PAYLOAD_TYPE;
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::world::outbox::{OutboxState, Queue};
use norn_kernel::world::outbox_ledger::OutcomeSource;
use norn_kernel::{
    CellCommit, CellHost as _, Command, CommandId, Consumed, FreshnessPolicy, Generation,
};
use serde::Serialize;
use serde_json::json;

use super::source::{Item, WriteAccess};
use super::{DriveHost, Intent, moved, unknown};
use crate::refusal::Refusal;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Delivery {
    command: String,
    revision: String,
    outcome_digest: String,
    #[serde(skip)]
    consumed: bool,
}

fn command_id(key: &str) -> String {
    format!("drive.release/{key}/command/0")
}

fn evidence(key: &str, item: &Item) -> RuntimeObject {
    RuntimeObject::from([
        ("ok".to_owned(), RuntimeValue::Bool(true)),
        ("command".to_owned(), RuntimeValue::String(command_id(key))),
        ("name".to_owned(), RuntimeValue::String(item.name.clone())),
        (
            "revision".to_owned(),
            RuntimeValue::String(item.revision.clone()),
        ),
    ])
}

fn require_command(
    command: &Command<RuntimeObject>,
    key: &str,
    item: &str,
    intent: &Intent,
) -> Result<(), Refusal> {
    let expected = json!({
        "type":CONNECTOR_COMMAND_PAYLOAD_TYPE,"connector":"drive","operation":"update",
        "doctype":"DriveItem","actionId":"drive.release","actionCall":format!("drive.release/{key}"),
        "name": item,"fields":{"name":intent.requested,"revision":intent.revision}
    });
    if command.id.0 != command_id(key)
        || command.idempotency_key.0 != command.id.0
        || command.generation != Generation(0)
        || command.freshness != FreshnessPolicy::AppendOnly
        || command.deadline.is_some()
        || serde_json::to_value(&command.payload).map_err(Refusal::host)? != expected
    {
        return Err(unknown());
    }
    Ok(())
}

impl DriveHost {
    pub(super) fn delivery(&self, key: &str, item: &Item) -> Result<Option<Delivery>, Refusal> {
        let command = command_id(key);
        let head = self
            .cell
            .host()
            .cell()?
            .owner()
            .read()
            .outbox_ledger(&command)
            .map_err(|_err| unknown())?
            .ok_or_else(unknown)?
            .head_projection();
        if head.generation != 0 || head.queue != Queue::Fifo {
            return Err(unknown());
        }
        let consumed = match head.state {
            OutboxState::Requested if head.outcome.is_none() => return Ok(None),
            OutboxState::Consumed { .. } => true,
            OutboxState::Succeeded => false,
            OutboxState::Requested
            | OutboxState::Dispatched { .. }
            | OutboxState::OutcomeUnknown { .. }
            | OutboxState::Failed
            | OutboxState::Compensated
            | OutboxState::CompensationPending { .. }
            | OutboxState::ReconciliationRequired { .. } => return Err(unknown()),
        };
        let outcome = head.outcome.ok_or_else(unknown)?;
        if !outcome.ok || !matches!(outcome.source, OutcomeSource::DispatchProof { .. }) {
            return Err(unknown());
        }
        let bytes = canonical_json_of(&evidence(key, item)).map_err(Refusal::host)?;
        let outcome_digest = outcome.outcome_digest.to_hex();
        if HashProfile::Norn1.hash_canonical_bytes(&bytes) != outcome_digest {
            return Err(moved());
        }
        Ok(Some(Delivery {
            command,
            revision: item.revision.clone(),
            outcome_digest,
            consumed,
        }))
    }

    pub(super) fn deliver(
        &self,
        access: &WriteAccess<'_>,
        request: &Intent,
        key: &str,
    ) -> Result<Delivery, Refusal> {
        let observation = access.observation();
        let session = observation.session(self)?;
        let observed = observation.item();
        let existing = self.delivery(key, observed)?;
        if let Some(complete) = existing.filter(|r| r.consumed) {
            return Ok(complete);
        }
        let command = CommandId(command_id(key));
        session.require_current(self.current_time()?)?;
        let claim = self
            .cell
            .host()
            .cell()?
            .claim_head(&command, Generation(0))
            .map_err(|_err| unknown())?;
        let target = &self.config.target;
        let new_item;
        let (item, performed) = match claim {
            ClaimOutcome::Fresh(ref staged) => {
                require_command(staged, key, &target.item, request)?;
                let change = crate::enterprise_effect::dispatch_version(
                    &target.drive,
                    &target.item,
                    &observed.revision,
                    &request.revision,
                    &observed.name,
                    &request.requested,
                    staged.generation.0,
                )
                .ok_or_else(unknown)?;
                session.require_current(self.current_time()?)?;
                new_item = target
                    .rename(session, &self.config.directory.tenant, request, change)
                    .map_err(|_err| unknown())?;
                let performed = self
                    .cell
                    .host()
                    .cell()?
                    .complete_perform(staged, evidence(key, &new_item))
                    .map_err(|_err| unknown())?
                    .ok_or_else(unknown)?;
                (&new_item, performed)
            }
            ClaimOutcome::Recorded {
                command: ref staged,
                performed,
            } => {
                require_command(staged, key, &target.item, request)?;
                (observed, performed)
            }
            ClaimOutcome::Empty
            | ClaimOutcome::HeadFenced { .. }
            | ClaimOutcome::OutcomeUnknown(_) => return Err(unknown()),
        };
        let field = |key: &str| {
            performed
                .input
                .get(key)
                .and_then(RuntimeValue::as_str)
                .ok_or_else(unknown)
        };
        if performed.input.len() != 4
            || performed.input.get("ok") != Some(&RuntimeValue::Bool(true))
            || field("command")? != performed.command.0
            || !crate::enterprise_effect::consume_result(
                &command.0,
                &performed.command.0,
                performed.generation.0,
                &item.revision,
                field("revision")?,
                &item.name,
                field("name")?,
            )
        {
            return Err(unknown());
        }
        self.cell
            .host()
            .cell()?
            .commit(CellCommit::empty().consuming(Consumed::Result {
                command,
                generation: Generation(0),
            }))
            .map_err(|_err| unknown())?;
        self.delivery(key, item)?
            .filter(|result| result.consumed)
            .ok_or_else(unknown)
    }
}
