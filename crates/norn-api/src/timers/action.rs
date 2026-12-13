//! An action timer runs as a dedicated service subject under the active
//! definitions and ordinary action, row and marking policies. Its successful
//! action commit consumes precisely the scheduling incarnation. A declared
//! precondition refusal consumes it with an audit event, fenced at the head
//! the decision read. All other failures leave it pending for due-work backoff.

use norn_cell::engine::SqlEngine;
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCallRecord, ActionOutcome, ActionRefusal, CellHost, DueTimer, FactKey,
    LogicalTime, RefusalCategory, TurnEnvelopeMeter,
};

use crate::authz::{AccessRequest, KernelAuthorizer, Operation};
use crate::host::{ActionCell, DevHost};
use crate::refusal::Refusal;

pub(super) const TYPE: &str = "norn.action.timer/v1";
use super::{TIMER_KEY_PREFIX, TIMER_PRINCIPAL as ACTOR};

struct Delivery<'a> {
    source: &'a str,
    timer: &'a str,
    action: &'a str,
    ids: &'a RuntimeObject,
}

impl<'a> Delivery<'a> {
    /// Require the scheduling transaction to have created the named v2 call record.
    fn read<E: SqlEngine>(
        cell: &ActionCell<E>,
        due: &'a DueTimer<RuntimeObject>,
    ) -> Result<Self, Refusal> {
        let payload = &due.timer.payload;
        let field = |name| {
            payload
                .get(name)
                .and_then(RuntimeValue::as_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| Refusal::host(format!("invalid action timer {name}")))
        };
        let (source, call_id, timer) = (
            field("sourceAction")?,
            field("actionCall")?,
            field("timer")?,
        );
        let Some(RuntimeValue::Object(ids)) = payload.get("ids") else {
            return Err(Refusal::host("missing action timer ids"));
        };
        if ids.is_empty()
            || ids.iter().any(|(name, id)| {
                name.trim().is_empty() || id.as_str().is_none_or(|id| id.trim().is_empty())
            })
            || due.timer.id.0 != format!("{call_id}/timer/{timer}")
            || call_id
                .split_once('/')
                .is_none_or(|(id, key)| id != source || key.is_empty())
        {
            return Err(Refusal::host("invalid action timer identity or bindings"));
        }
        let receipt = cell
            .owner()
            .read()
            .receipt_at(due.incarnation.0)
            .map_err(Refusal::host)?;
        let scheduled = receipt.is_some_and(|r| {
            r.body.written.iter().any(|row| {
                row.object_type == ACTION_CALL_TYPE && row.key == call_id && row.version == 1
            })
        });
        let record = cell
            .load(&FactKey::new(ACTION_CALL_TYPE, call_id))
            .map_err(Refusal::host)?;
        if !scheduled
            || !record
                .values
                .as_ref()
                .and_then(ActionCallRecord::from_values)
                .is_some_and(|record| {
                    record.action_id == source
                        && record.attribution.effect_kind.as_deref() == Some("v2")
                })
        {
            return Err(Refusal::host("timer was not staged by its v2 source call"));
        }
        Ok(Self {
            source,
            timer,
            action: field("action")?,
            ids,
        })
    }
}

pub(super) fn deliver<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    due: &DueTimer<RuntimeObject>,
    now: LogicalTime,
    meter: &mut TurnEnvelopeMeter,
) -> Result<(), Refusal> {
    let delivery = Delivery::read(cell, due)?;
    host.authorizer
        .with_timer_principal(&mut || dispatch(host, cell, &delivery, due, now, meter))
}

fn dispatch<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    delivery: &Delivery<'_>,
    due: &DueTimer<RuntimeObject>,
    now: LogicalTime,
    meter: &mut TurnEnvelopeMeter,
) -> Result<(), Refusal> {
    host.authorizer.authorize(&AccessRequest {
        scope: host.scope(),
        actor: Some(ACTOR),
        operation: Operation::CallAction(delivery.action.into()),
    })?;
    let ((version, receipt), admitted) = host
        .retained(&cell.owner().read())?
        .ok_or_else(|| Refusal::host("no action definitions for timer"))?;
    if host
        .authorizer
        .authority_version()
        .is_some_and(|v| v != version)
        || host
            .authorizer
            .authority_identity()
            .is_some_and(|id| id != (version, receipt))
    {
        return Err(Refusal::host("timer action authority is stale"));
    }
    let (_, source_action) = admitted
        .actions
        .iter()
        .find(|(_, a)| a.action_id == delivery.source)
        .ok_or_else(|| Refusal::host("timer source action is not installed"))?;
    if !crate::action_catalog::declares_v2_timer(source_action, delivery.timer, delivery.action) {
        return Err(Refusal::host(
            "timer target is not declared by source action",
        ));
    }
    let (artifact, action) = admitted
        .actions
        .iter()
        .find(|(_, a)| a.action_id == delivery.action)
        .ok_or_else(|| Refusal::host("timer target is not installed"))?;
    let contract = crate::action_catalog::v2_contract(action)
        .ok_or_else(|| Refusal::host("timer target is not a v2 action"))?;
    if crate::approvals::gate(cell, delivery.action)?.is_some() {
        return Err(Refusal::host("timer target requires approval evaluation"));
    }
    let ids = contract
        .bindings
        .iter()
        .filter_map(|b| {
            delivery
                .ids
                .get(&b.name)
                .map(|id| (b.name.clone(), id.clone()))
        })
        .collect();
    let input = RuntimeObject::from([("ids".to_owned(), RuntimeValue::Object(ids))]);
    let digest = norn_ir::canonical::domain_hash_hex(
        b"norn.action.timer/v1\0",
        &(&due.timer.id.0, due.incarnation.0),
    )
    .map_err(Refusal::host)?;
    let key = format!("{TIMER_KEY_PREFIX}{digest}");
    let mut kernel_call = crate::step_pin::build_kernel_call(
        host, cell, artifact, action, ACTOR, &input, &key, now, None,
    );
    kernel_call.turn.consumes = Some(due.consumed());
    let model = cell.owner().model().clone();
    let catalog = model
        .type_catalog()
        .with_governing_laws(model.law_artifacts())
        .with_action_rules(&admitted.rules)
        .with_transition_guards(&admitted.guards);
    let authority = KernelAuthorizer(host.authorizer.as_ref(), host.scope(), Some(&admitted.v2));
    cell.with_definitions_version(version, |cell| {
        let head = cell
            .owner()
            .read()
            .head_commit_seq()
            .map_err(Refusal::host)?;
        match norn_kernel::commit_action_with_meter(cell, &catalog, &kernel_call, &authority, meter)
        {
            Ok(ActionOutcome::Committed { .. }) => Ok(()),
            Ok(ActionOutcome::Replayed { .. }) => {
                Err(Refusal::host("timer call key already committed"))
            }
            Err(ActionRefusal::V2Domain {
                category: RefusalCategory::Precondition,
                refusal,
            }) if refusal.reason.is_some() => cell
                .commit_timer_refusal(due, head, delivery.action, &refusal.code)
                .map(|_| ())
                .map_err(|error| Refusal::from_commit_host_error(&error)),
            Err(error) => Err(crate::actions::kernel_refusal(
                host,
                ACTOR,
                delivery.action,
                &error,
            )),
        }
    })
    .map_err(Refusal::host)?
}
