//! Thin Rivet `CellActor` glue over [`norn_host::session::authority`].

use std::sync::Arc;

use norn_api::scope::CellScope;
use norn_host::session::authority::{
    AuthorityReply, VerifiedSessionCaller, dispatch_control, mint_capability, revoke_principal,
};
pub use norn_host::session::authority::{CAPABILITIES_PATH, CONTROL_PATH, REVOKE_PATH};
use rivetkit::{ActorHttpResponse, Ctx};

use crate::core::Call;
use crate::runtime_adapter::RivetDispatcher;
use crate::session::capability::signer_from_config;

use super::{CellActor, json_response, now_ms, refusal};

fn into_response(reply: AuthorityReply) -> ActorHttpResponse {
    json_response(reply.status, reply.body).into()
}

impl CellActor {
    /// Handle `/v1/sessions/*` authority routes on `CellActor`, returning `None` for other paths.
    pub(super) async fn handle_session_route(
        self: &Arc<Self>,
        ctx: &Ctx<Self>,
        scope: &CellScope,
        call: &Call,
    ) -> Option<ActorHttpResponse> {
        if call.method != "POST" {
            return None;
        }
        let path = call.path.as_str();
        if !matches!(path, CAPABILITIES_PATH | REVOKE_PATH | CONTROL_PATH) {
            return None;
        }
        let now = now_ms();
        let caller = self
            .resolve_session_caller(call.authorization.clone(), now)
            .await;
        let body = call.body.as_deref().unwrap_or_default();
        let signer = signer_from_config(&self.config);
        match path {
            CAPABILITIES_PATH => Some(into_response(mint_capability(
                scope,
                caller,
                body,
                signer,
                uuid::Uuid::new_v4().to_string(),
                now,
            ))),
            REVOKE_PATH | CONTROL_PATH => {
                let client = match ctx.client() {
                    Ok(client) => client,
                    Err(error) => {
                        return Some(
                            refusal(
                                503,
                                "host.unavailable",
                                "host",
                                "actor client unavailable",
                                &format!("{error:#}"),
                                true,
                            )
                            .into(),
                        );
                    }
                };
                let dispatcher = RivetDispatcher::new(client);
                let reply = if path == REVOKE_PATH {
                    revoke_principal(
                        &dispatcher,
                        scope,
                        caller,
                        body,
                        signer,
                        format!("revoke:{}:{now}", uuid::Uuid::new_v4()),
                        now,
                    )
                    .await
                } else {
                    dispatch_control(&dispatcher, scope, caller, body, signer, now).await
                };
                Some(into_response(reply))
            }
            _ => None,
        }
    }

    async fn resolve_session_caller(
        &self,
        authorization: Option<String>,
        now: u64,
    ) -> Option<VerifiedSessionCaller> {
        self.cell
            .call(move |slot| {
                slot.core
                    .as_ref()
                    .and_then(|core| core.session_caller(authorization.as_deref(), now))
            })
            .await
            .ok()
            .flatten()
            .map(|caller| VerifiedSessionCaller {
                subject_id: caller.subject_id,
                roles: caller.roles,
                markings: caller.markings,
            })
    }
}
