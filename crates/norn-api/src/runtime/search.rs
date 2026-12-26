use norn_cell::engine::SqlEngine;

use super::{CellRuntime, HttpResponse};
use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn dispatch_search(
        &self,
        method: &str,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> HttpResponse {
        if method != "POST" {
            return HttpResponse::method_not_allowed("POST");
        }
        let result = self
            .definitions_epoch
            .read()
            .map_err(Refusal::host)
            .and_then(|_epoch| {
                with_actor(actor, || {
                    crate::search_routes::search(
                        &self.host,
                        scope,
                        actor.map(|caller| caller.user_id.as_str()),
                        body,
                        &PolicyObjectAccess,
                        crate::search_routes::DEADLINE,
                    )
                })
            });
        match result {
            Ok(answer) => HttpResponse::disclosed(&answer),
            Err(refusal) => HttpResponse::refusal(&refusal),
        }
    }
}
