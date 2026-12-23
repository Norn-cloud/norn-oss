use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;
use norn_cell::timer_hold::OverdueAction;
use serde::Serialize;
use utoipa::ToSchema;

use super::{CellRuntime, HttpRequest, HttpResponse, encode_json_result};
use crate::authz::read_denied;
use crate::host::DevHost;
use crate::policy::{LocalActor, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub(crate) const TIMERS_PATH: &str = "/v1/cell/timers";

const REFUSED_NOTE: &str = "This timed action is not permitted. It is tried again after the next change in the store and at least every six hours, and runs once access is fixed.";

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimedActions {
    actions: Vec<TimedAction>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimedAction {
    action: String,
    overdue: u64,
    oldest_due_ms: u64,
    refused: u64,
    #[doc = " Present when `refused` is not zero: what happened and what makes the action run again."]
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'static str>,
}

impl From<OverdueAction> for TimedAction {
    fn from(found: OverdueAction) -> Self {
        Self {
            action: found.action,
            overdue: found.overdue,
            oldest_due_ms: found.oldest_due,
            refused: found.refused,
            note: (found.refused > 0).then_some(REFUSED_NOTE),
        }
    }
}

#[utoipa::path(get, path = "/v1/cell/timers", operation_id = "get_overdue_timers",
    params(ScopeQuery),
    responses(
        (status = 200, description = "Timed actions that are past their time and have not run, counted by action, for a caller with the audit permission. `refused` counts those that wait because they are not permitted.", body = TimedActions),
        (status = 403, description = "Scope or authority denied", body = Refusal)
    )
)]
pub fn get_overdue_timers<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    now_ms: u64,
) -> Result<TimedActions, Refusal> {
    let actor = actor
        .filter(|actor| !actor.trim().is_empty())
        .ok_or_else(read_denied)?;
    let _epoch = host.definition_read()?;
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .map_err(|_refusal| read_denied())?;
    if !host.audits(actor) {
        return Err(read_denied());
    }
    let actions = host
        .cell()?
        .owner()
        .read()
        .overdue_action_timers(now_ms)
        .map_err(Refusal::host)?
        .into_iter()
        .map(TimedAction::from)
        .collect();
    Ok(TimedActions { actions })
}

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn dispatch_timers(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        if req.method != "GET" {
            return HttpResponse::method_not_allowed("GET");
        }
        if params
            .keys()
            .any(|name| !matches!(name.as_str(), "orgId" | "environmentId"))
        {
            return HttpResponse::refusal(&Refusal::invalid("unexpected timers parameter"));
        }
        encode_json_result(self.with_definitions(|host, now| {
            with_actor(actor, || {
                get_overdue_timers(
                    host,
                    scope,
                    actor.map(|caller| caller.user_id.as_str()),
                    now.as_millis(),
                )
            })
        }))
    }
}
