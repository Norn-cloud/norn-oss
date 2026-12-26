use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;

use super::{CellRuntime, HttpRequest, HttpResponse, percent_decode_path};
use crate::object_routes::prose::{ProseAt, ProseChange, edit_prose_text, get_prose_text};
use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn dispatch_prose(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
        raw: [&str; 3],
    ) -> HttpResponse {
        let editing = req.method == "POST";
        if !editing && req.method != "GET" {
            return HttpResponse::method_not_allowed("GET, POST");
        }
        let given = req
            .query
            .split('&')
            .filter(|field| !field.is_empty())
            .count();
        if given != params.len()
            || params
                .keys()
                .any(|key| !matches!(key.as_str(), "orgId" | "environmentId"))
        {
            return HttpResponse::refusal(&Refusal::invalid(
                "text accepts only orgId and environmentId once each",
            ));
        }
        let [Ok(object_type), Ok(id), Ok(field)] = raw.map(percent_decode_path) else {
            return HttpResponse::refusal(&Refusal::invalid(
                "a path segment is not UTF-8 once decoded",
            ));
        };
        let at = ProseAt {
            object_type: &object_type,
            id: &id,
            field: &field,
        };
        let _epoch = match self.definitions_epoch.read() {
            Ok(epoch) => epoch,
            Err(error) => return HttpResponse::refusal(&Refusal::host(error)),
        };
        let caller = actor.map(|caller| caller.user_id.as_str());
        let (host, access, now) = (&self.host, &PolicyObjectAccess, self.clock_ms());
        let answer = with_actor(actor, || -> Result<HttpResponse, Refusal> {
            if editing {
                let change: ProseChange = serde_json::from_str(&req.body)
                    .map_err(|error| Refusal::invalid(error.to_string()))?;
                edit_prose_text(host, scope, caller, at, &change, access, now)
                    .map(|edited| HttpResponse::disclosed(&edited))
            } else {
                get_prose_text(host, scope, caller, at, access, now)
                    .map(|text| HttpResponse::disclosed(&text))
            }
        });
        answer.unwrap_or_else(|refusal| HttpResponse::refusal(&refusal))
    }
}
