use norn_cell::engine::SqlEngine;
use norn_kernel::{ActionOutcome, TypeCatalog};

use super::kernel_refusal;
use crate::{authz::KernelAuthorizer, host::DevHost, refusal::Refusal};

/// Commit a call past its gate, as the caller gets it: under an approval,
/// the commit names the approval it consumes in its own transaction,
/// and a refusal that decides the approved call is recorded. A step
/// attempt's call names that attempt as its owner the same way.
pub(super) fn commit_call<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut crate::host::ActionCell<E>,
    catalog: &TypeCatalog<'_>,
    kernel_call: &norn_kernel::ActionCall<'_>,
    approval: Option<&str>,
    attempt: Option<&crate::approvals::StepAttempt>,
) -> Result<ActionOutcome, Refusal> {
    let kernel_call = &norn_kernel::ActionCall {
        approved_intent: approval
            .map(|decision| crate::approvals::approved_intent(cell, decision))
            .transpose()?,
        ..kernel_call.clone()
    };
    let observer = norn_cell::action_observer::current();
    if let Some(observer) = &observer
        && approval.is_some()
    {
        observer.approval(norn_kernel::ApprovalTrace::Decided);
    }
    let observed_catalog = observer
        .as_ref()
        .map(|observer| catalog.clone().with_decision_observer(observer.as_ref()));
    let catalog = observed_catalog.as_ref().unwrap_or(catalog);
    let retained = host.retained(&cell.owner().read())?;
    let v2 = retained.as_ref().map(|(_, actions)| &actions.v2);
    let kernel_authorizer = KernelAuthorizer(host.authorizer.as_ref(), host.scope(), v2);
    let commit = |cell: &mut crate::host::ActionCell<E>| {
        norn_kernel::commit_action(cell, catalog, kernel_call, &kernel_authorizer).map_err(
            |error| {
                kernel_refusal(
                    host,
                    &kernel_call.actor,
                    &kernel_call.action.action_id,
                    &error,
                )
            },
        )
    };
    let mut events = Vec::new();
    if let Some(decision) = approval {
        events.push(
            norn_cell::decision_ledger::ApprovalConsumed {
                decision_id: decision.to_owned(),
            }
            .event()
            .map_err(Refusal::host)?,
        );
    }
    if let Some(attempt) = attempt {
        events.push(
            norn_cell::decision_ledger::StepCallOwner {
                run_id: attempt.run_id.clone(),
                command_id: attempt.command.clone(),
                generation: attempt.generation,
            }
            .event()
            .map_err(Refusal::host)?,
        );
    }
    let committed = if events.is_empty() {
        commit(cell)
    } else {
        cell.attributed(events, commit)
    };
    committed.map_err(|refusal| crate::approvals::refused_under(cell, approval, refusal))
}
