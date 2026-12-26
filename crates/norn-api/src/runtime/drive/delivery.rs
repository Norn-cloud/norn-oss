use norn_cell::ClaimOutcome;
use norn_ir::canonical::{HashProfile, canonical_json_of};
use norn_ir::v2::connector_function::CONNECTOR_COMMAND_PAYLOAD_TYPE;
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::world::outbox::{OutboxState, Queue};
use norn_kernel::world::outbox_ledger::OutcomeSource;
use norn_kernel::{
    CellCommit, CellHost as _, Command, Consumed, FreshnessPolicy, Generation, LogicalTime,
    Performed,
};
use serde::Serialize;
use serde_json::json;

use super::source::{Item, WriteAccess};
use super::{DriveHost, Intent, moved, unknown};
use crate::enterprise_effect::{Patch, Receipt, Rename};
use crate::principal::enterprise::Delegation;
use crate::refusal::Refusal;

pub(crate) struct ClaimedRename<'a> {
    delegation: &'a Delegation<'a>,
    change: Rename<'a>,
}

impl<'a> ClaimedRename<'a> {
    pub(crate) fn for_delegation(self, caller: &Delegation<'_>) -> Result<Rename<'a>, Refusal> {
        if !std::ptr::eq(caller, self.delegation) {
            return Err(unknown());
        }
        Ok(self.change)
    }
}

impl Intent {
    fn patch(&self) -> Patch<'_> {
        Patch {
            revision: &self.revision,
            name: &self.requested,
        }
    }
}

impl Item {
    fn for_command<'a>(&'a self, command: &'a str) -> Receipt<'a> {
        Receipt {
            command,
            revision: &self.revision,
            name: &self.name,
        }
    }
}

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
    pending: Vec<Command<RuntimeObject>>,
    key: &str,
    item: &str,
    intent: &Intent,
) -> Result<Command<RuntimeObject>, Refusal> {
    let [command]: [_; 1] = pending.try_into().map_err(|_commands| unknown())?;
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
    Ok(command)
}

fn recorded_fields(performed: &Performed<RuntimeObject>) -> Result<Receipt<'_>, Refusal> {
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
    {
        return Err(unknown());
    }
    Ok(Receipt {
        command: &performed.command.0,
        revision: field("revision")?,
        name: field("name")?,
    })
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
            return Err(if consumed { moved() } else { unknown() });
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
        let needs_write = existing.is_none();
        if let Some(complete) = existing.filter(|r| r.consumed) {
            if observed.name != request.requested || observed.revision == request.revision {
                return Err(moved());
            }
            return Ok(complete);
        }
        let target = &self.config.target;
        let mut cell = self.cell.host().cell()?;
        let pending = cell.pending_commands().map_err(|_err| unknown())?;
        let staged = require_command(pending, key, &target.item, request)?;
        let change = if needs_write {
            Some(
                crate::enterprise_effect::dispatch_version(
                    &target.drive,
                    &target.item,
                    &observed.revision,
                    &request.revision,
                    &observed.name,
                    &request.requested,
                    staged.generation.0,
                )
                .ok_or_else(unknown)?,
            )
        } else {
            None
        };
        let now = self.current_time()?;
        session.require_current(now)?;
        cell.advance_to(LogicalTime::from_millis(now));
        let claim = cell
            .claim_head(&staged.id, staged.generation)
            .map_err(|_err| unknown())?;
        drop(cell);
        let new_item;
        let (item, performed) = match claim {
            ClaimOutcome::Fresh(ref claimed) => {
                if claimed != &staged {
                    return Err(unknown());
                }
                let change = ClaimedRename {
                    delegation: session.graph(),
                    change: change.ok_or_else(unknown)?,
                };
                self.current_time()
                    .and_then(|now| session.require_current(now))
                    .map_err(|_err| unknown())?;
                new_item = target
                    .rename(session, &self.config.directory.tenant, request, change)
                    .map_err(|_err| unknown())?;
                let answered = self.current_time();
                let mut cell = self.cell.host().cell()?;
                if let Ok(now) = answered {
                    cell.advance_to(LogicalTime::from_millis(now));
                }
                let performed = cell
                    .complete_perform(claimed, evidence(key, &new_item))
                    .map_err(|_err| unknown())?
                    .ok_or_else(unknown)?;
                (&new_item, performed)
            }
            ClaimOutcome::Recorded { command, performed } => {
                if command != staged || change.is_some() {
                    return Err(unknown());
                }
                (observed, performed)
            }
            ClaimOutcome::Empty
            | ClaimOutcome::HeadFenced { .. }
            | ClaimOutcome::OutcomeUnknown(_) => return Err(unknown()),
        };
        let reviewed = request.patch();
        let live = item.for_command(&staged.id.0);
        let recorded = recorded_fields(&performed)?;
        if !crate::enterprise_effect::consume_result(
            &reviewed,
            live,
            recorded,
            performed.generation.0,
        ) {
            return Err(unknown());
        }
        self.cell
            .host()
            .cell()?
            .commit(CellCommit::empty().consuming(Consumed::Result {
                command: staged.id,
                generation: staged.generation,
            }))
            .map_err(|_err| unknown())?;
        self.delivery(key, item)?
            .filter(|result| result.consumed)
            .ok_or_else(unknown)
    }
}
