//! Dispatch through the tenant gate before considering any host tool.
use super::{ACCESS_DECIDE_PATH, Admitted, PROVISION_PATH, State, Tenant, poisoned_state};
use crate::{
    mcp::WebFetchExchange,
    principal::PrincipalResolver,
    server::{self, Request, Response},
};
use norn_cell::engine::SqlEngine;
use std::sync::Arc;

impl<E: SqlEngine> Tenant<E> {
    /// Serve one request; every outcome is a status and a JSON document.
    pub fn handle(
        &mut self,
        principals: &dyn PrincipalResolver,
        request: &Request<'_>,
    ) -> Response {
        self.handle_with_web_fetch(principals, request, None)
    }

    /// Handle web fetches when only the request's whole-second clock is available.
    pub fn handle_with_web_fetch(
        &mut self,
        principals: &dyn PrincipalResolver,
        request: &Request<'_>,
        exchange: Option<&mut WebFetchExchange<'_>>,
    ) -> Response {
        self.handle_with_web_fetch_at(
            principals,
            request,
            exchange,
            request.now.saturating_mul(1_000),
        )
    }

    /// Keep the host's millisecond clock for durable operations. The request's
    /// whole seconds are used for credentials and can predate the store floor.
    pub fn handle_with_web_fetch_at(
        &mut self,
        principals: &dyn PrincipalResolver,
        request: &Request<'_>,
        mut exchange: Option<&mut WebFetchExchange<'_>>,
        clock_ms: u64,
    ) -> Response {
        if let Some(web) = exchange.as_mut() {
            web.pending = None;
        }

        if request.path == crate::federation::DELIVER_PATH
            && let Some(actor) = self.federation()
        {
            return actor.handle(request, clock_ms);
        }
        match self.outside(false).admit::<E>(principals, request) {
            Ok(Admitted::Member(caller)) => {
                self.handle_admitted(principals, request, Some(caller), clock_ms, None, exchange)
            }
            Ok(Admitted::Provisioner) => {
                self.handle_admitted(principals, request, None, clock_ms, None, exchange)
            }
            Err(response) => response,
        }
    }

    /// Serve a request the gate admitted: a verified member or provisioner.
    pub(super) fn handle_admitted(
        &mut self,
        principals: &dyn PrincipalResolver,
        request: &Request<'_>,
        member: Option<crate::policy::Caller>,
        clock_ms: u64,
        configured: Option<std::collections::BTreeSet<norn_cell::flow_run::ConnectionBindingPin>>,
        exchange: Option<&mut WebFetchExchange<'_>>,
    ) -> Response {
        if request.path == PROVISION_PATH {
            return server::respond_at(self.provision(principals, request), request.now);
        }
        let Some(caller) = member else {
            return server::respond_at(Err(norn_api::authz::read_denied()), request.now);
        };
        if let State::Serving(serving) = &mut self.state {
            if let Err(error) = serving.refresh_definitions()
                && !error.allows_repair(request)
            {
                return server::respond_at(Err(error.into_refusal()), request.now);
            }
            if !serving.host.has_pseudonym_key() {
                serving
                    .host
                    .set_pseudonym_secret(self.disclosure.pseudonym_secret.as_deref());
            }
            if let Some(remote) = &self.peers.remote
                && !serving.host.has_remote_worlds()
            {
                serving.host.set_remote_worlds(Arc::clone(remote));
            }
        }
        match &self.state {
            State::Serving(serving) if request.path == ACCESS_DECIDE_PATH => {
                self.decide_access(&serving.host, request, &caller)
            }
            State::Serving(serving) if request.path == "/v1/access" => {
                let actions = match serving.actions.read() {
                    Ok(slot) => slot.clone(),
                    Err(error) => {
                        return server::respond_at(Err(poisoned_state(&error)), request.now);
                    }
                };
                server::access(
                    &serving.host,
                    principals,
                    &self.caller,
                    &serving.object_types,
                    &server::RoleExplainer {
                        reads: &serving.role_reads,
                        actions: actions.as_deref(),
                    },
                    request,
                )
            }
            State::Serving(serving) => {
                if let Some(engine) = &self.engine
                    && let Some(response) =
                        server::analytics(&serving.host, principals, engine, None, request)
                {
                    return response;
                }
                self.with_questions(serving, clock_ms, configured, |questions| {
                    crate::questions::with_evaluation_cutoff(
                        request,
                        questions,
                        clock_ms,
                        |request, runtime| {
                            if request.path == crate::mcp::MCP_PATH {
                                return crate::mcp::serve_with(
                                    &serving.host,
                                    principals,
                                    runtime,
                                    &self.kinds,
                                    request,
                                    exchange,
                                );
                            }
                            server::handle_all(
                                &serving.host,
                                principals,
                                runtime,
                                &self.kinds,
                                request,
                            )
                        },
                    )
                })
            }
            State::Vacant => self.vacant(principals, request, &caller, None),
            State::Unopenable(reason) => self.vacant(principals, request, &caller, Some(reason)),
        }
    }
}
