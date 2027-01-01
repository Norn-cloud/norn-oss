use std::collections::BTreeMap;
use std::time::Duration;

use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};

use super::{CellRuntime, HttpRequest, HttpResponse, encode_json_result};
use crate::authz::{AccessRequest, Operation, read_denied};
use crate::policy::{LocalActor, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub(crate) const END_SIGN_INS_PATH: &str = "/v1/cell/sign-ins:end";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EndSignIns {
    person: String,
    reason: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EndedSignIns {
    person: String,
    issued_through: u64,
}

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn dispatch_end_sign_ins(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        if req.method != "POST" {
            return HttpResponse::method_not_allowed("POST");
        }
        if params
            .keys()
            .any(|name| !matches!(name.as_str(), "orgId" | "environmentId"))
        {
            return HttpResponse::refusal(&Refusal::invalid("unexpected sign-in parameter"));
        }
        encode_json_result(with_actor(actor, || {
            self.end_asked(scope, actor, &req.body)
        }))
    }

    fn end_asked(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<EndedSignIns, Refusal> {
        let operator = actor.map(|actor| actor.user_id.as_str());
        let host = self.host();
        host.authorizer.authorize(&AccessRequest {
            scope: host.scope(),
            actor: operator,
            operation: Operation::EndSignIns,
        })?;
        host.scope()
            .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
            .map_err(|_refusal| read_denied())?;
        let operator = operator.ok_or_else(read_denied)?;
        let asked: EndSignIns = serde_json::from_str(body).map_err(|_error| {
            Refusal::invalid("ending sign-ins needs a JSON object with person and reason")
        })?;
        let mut ids = ["user:", "service:"]
            .iter()
            .filter_map(|kind| asked.person.strip_prefix(kind));
        if ids.next().is_none_or(str::is_empty) {
            return Err(Refusal::invalid(
                "name the person or service by their full id (user:ada)",
            ));
        }
        let at_secs = Duration::from_millis(self.clock_ms()).as_secs();
        let ended = self.end_sign_ins(&asked.person, (operator, &asked.reason), at_secs)?;
        Ok(EndedSignIns {
            person: ended.person,
            issued_through: ended.revocation_epoch,
        })
    }
}
