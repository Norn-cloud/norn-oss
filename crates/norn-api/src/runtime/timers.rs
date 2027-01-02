use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;
use serde::Serialize;
use utoipa::ToSchema;

use super::{CellRuntime, HttpRequest, HttpResponse, encode_json_result};
use crate::actions::timers::{any_overdue, overdue, retained_actions};
use crate::authz::read_denied;
use crate::host::DevHost;
use crate::object_routes::ObjectAccess;
use crate::object_routes::activity::ChangeReader;
use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub(crate) const TIMERS_PATH: &str = "/v1/cell/timers";

const REFUSED_NOTE: &str = "This timed action is not permitted. It is tried again after the next change in the store and at least every six hours, and runs once access is fixed.";

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimedActions {
    actions: Vec<TimedAction>,
    #[doc = " True when more timed actions were overdue than one answer looks at. Only the oldest 1,000 were looked at."]
    partial: bool,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimedAction {
    action: String,
    overdue: u64,
    #[doc = " How long the oldest one has waited: `hours`, `days` or `weeks`."]
    oldest: &'static str,
    refused: u64,
    #[doc = " Present when `refused` is not zero: what happened and what makes the action run again."]
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'static str>,
}

const LOOKED_AT: usize = 1_000;
const DAY_MS: u64 = 24 * 60 * 60 * 1_000;
const WEEK_MS: u64 = 7 * DAY_MS;

const fn age(waited_ms: u64) -> &'static str {
    if waited_ms < DAY_MS {
        "hours"
    } else if waited_ms < WEEK_MS {
        "days"
    } else {
        "weeks"
    }
}

#[utoipa::path(get, path = "/v1/cell/timers", operation_id = "get_overdue_timers",
    params(ScopeQuery),
    responses(
        (status = 200, description = "Timed actions that are past their time and have not run, counted by action, for a caller with the audit permission. Only timed actions on records the caller can read are counted, among the 1,000 oldest. `refused` counts those that wait because they are not permitted.", body = TimedActions),
        (status = 403, description = "Scope or authority denied", body = Refusal),
        (status = 503, description = "The request was refused; repeat it. `object.reads_busy`: too many reads are waiting. `object.read_expired`: the read took too long, and nothing is returned in part.", body = Refusal)
    )
)]
pub fn get_overdue_timers<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    now_ms: u64,
) -> Result<TimedActions, Refusal> {
    let actor = actor
        .filter(|actor| !actor.trim().is_empty())
        .ok_or_else(read_denied)?;
    let reads = host.reads();
    reads.definition_read()?;
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .map_err(|_refusal| read_denied())?;
    if !host.audits(actor) {
        return Err(read_denied());
    }
    if !any_overdue(&reads, now_ms)? {
        let _readable = ChangeReader::open(&reads, actor, access)?;
        return Ok(TimedActions {
            actions: Vec::new(),
            partial: false,
        });
    }
    drop(reads);
    let reads = host.reads();
    reads.definition_read()?;
    let retained = retained_actions(host)?;
    let mut reader = ChangeReader::open(&reads, actor, access)?;
    let (timers, partial) = overdue(&reads, retained, now_ms, LOOKED_AT)?;
    let mut counted: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    for timer in timers {
        let mut readable = true;
        for (object_type, id) in &timer.records {
            readable = readable && reader.reads(object_type, id)?;
        }
        if readable {
            let (overdue, oldest, refused) =
                counted.entry(timer.action).or_insert((0, timer.due, 0));
            *overdue = overdue.saturating_add(1);
            *oldest = timer.due.min(*oldest);
            *refused = refused.saturating_add(u64::from(timer.held));
        }
    }
    let actions = counted
        .into_iter()
        .map(|(action, (overdue, oldest, refused))| TimedAction {
            action,
            overdue,
            oldest: age(now_ms.saturating_sub(oldest)),
            refused,
            note: (refused > 0).then_some(REFUSED_NOTE),
        })
        .collect();
    Ok(TimedActions { actions, partial })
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
                    &PolicyObjectAccess,
                    now.as_millis(),
                )
            })
        }))
    }
}
