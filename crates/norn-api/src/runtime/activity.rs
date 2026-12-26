use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;

use super::{CellRuntime, HttpRequest, HttpResponse};
use crate::object_routes::activity::{ActivityParams, get_activity};
use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

const KNOWN: [&str; 11] = [
    "orgId",
    "environmentId",
    "objectType",
    "id",
    "actor",
    "actionId",
    "from",
    "to",
    "limit",
    "cursor",
    "groupProseSessions",
];

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn dispatch_activity(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        if req.method != "GET" {
            return HttpResponse::method_not_allowed("GET");
        }
        let given = req
            .query
            .split('&')
            .filter(|field| !field.is_empty())
            .count();
        if given != params.len() || params.keys().any(|name| !KNOWN.contains(&name.as_str())) {
            return HttpResponse::refusal(&Refusal::invalid(
                "activity accepts each of its documented parameters once",
            ));
        }
        let take = |name: &str| params.get(name).cloned();
        let asked = ActivityParams {
            object_type: take("objectType"),
            id: take("id"),
            actor: take("actor"),
            action_id: take("actionId"),
            from: take("from"),
            to: take("to"),
            limit: take("limit"),
            cursor: take("cursor"),
            group_prose_sessions: take("groupProseSessions"),
        };
        let result = self
            .definitions_epoch
            .read()
            .map_err(Refusal::host)
            .and_then(|_epoch| {
                with_actor(actor, || {
                    get_activity(
                        &self.host,
                        scope,
                        actor.map(|caller| caller.user_id.as_str()),
                        &asked,
                        &PolicyObjectAccess,
                    )
                })
            });
        match result {
            Ok(page) => HttpResponse::disclosed(&page),
            Err(refusal) => HttpResponse::refusal(&refusal),
        }
    }
}
