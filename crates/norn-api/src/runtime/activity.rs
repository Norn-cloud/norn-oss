use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;

use super::{CellRuntime, HttpRequest, HttpResponse, encode_json_result};
use crate::cell_definitions::changes::{DefinitionsChangesQuery, get_definitions_changes};
use crate::object_routes::activity::{ActivityParams, get_activity};
use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

const KNOWN: [&str; 10] = [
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
];

pub(super) fn only(req: &HttpRequest, params: &BTreeMap<String, String>, known: &[&str]) -> bool {
    let given = req.query.split('&').filter(|field| !field.is_empty());
    given.count() == params.len() && params.keys().all(|name| known.contains(&name.as_str()))
}

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn dispatch_definition_changes(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        if req.method != "GET" {
            return HttpResponse::method_not_allowed("GET");
        }
        if !only(req, params, &["orgId", "environmentId", "before", "limit"]) {
            return HttpResponse::refusal(&Refusal::invalid(
                "definitions changes accept each documented parameter once",
            ));
        }
        let parsed = || {
            Ok(DefinitionsChangesQuery {
                before: params.get("before").map(|text| text.parse()).transpose()?,
                limit: params.get("limit").map(|text| text.parse()).transpose()?,
            })
        };
        let result = parsed()
            .map_err(|error: std::num::ParseIntError| Refusal::invalid(error.to_string()))
            .and_then(|query| {
                let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
                let actor_id = actor.map(|actor| actor.user_id.as_str());
                with_actor(actor, || {
                    get_definitions_changes(&self.host, scope, actor_id, &query)
                })
            });
        encode_json_result(result)
    }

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
        if !only(req, params, &KNOWN) {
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
