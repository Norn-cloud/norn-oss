//! `CellActor` endpoints that govern `SessionActor` lifecycles:
//!
//! - `POST /v1/sessions/capabilities`: mints a short-lived signed [`SessionCapability`]
//!   bound to the caller's verified identity, role authorization, and IFC marking clearance.
//! - `POST /v1/sessions/revoke`: revokes a principal and immediately kicks their live
//!   sockets on the target `SessionActor` via a signed [`SessionControlCommand::SessionKick`].
//! - `POST /v1/sessions/control`: delivers signed outbound control commands (`connector.send`,
//!   `crdt.lock`, `session.kick`) from Cell authority to `SessionActor`.

use std::sync::Arc;

use norn_api::scope::CellScope;
use rivetkit::{ActorHttpResponse, Ctx};
use serde::Deserialize;
use serde_json::json;

use crate::core::{Call, SessionCaller};
use crate::session::bridge::{SessionControlCommand, dispatch_control_to_session};
use crate::session::capability::{
    DEFAULT_CAPABILITY_LIFETIME_MS, MAX_CAPABILITY_LIFETIME_MS, SessionCapability, SessionMode,
    SessionSigner,
};
use crate::session::frame::{SessionAddress, SessionKind};

use super::{CellActor, json_response, now_ms, refusal};

/// Route path for minting signed `SessionActor` capabilities on `CellActor`.
pub const CAPABILITIES_PATH: &str = "/v1/sessions/capabilities";
/// Route path for live principal revocation on `CellActor`.
pub const REVOKE_PATH: &str = "/v1/sessions/revoke";
/// Route path for outbound Cell → Session control commands (`connector.send`, `crdt.lock`, `session.kick`).
pub const CONTROL_PATH: &str = "/v1/sessions/control";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MintRequest {
    kind: SessionKind,
    resource_key: String,
    #[serde(default = "default_write")]
    mode: SessionMode,
    #[serde(default)]
    ttl_ms: Option<u64>,
}

const fn default_write() -> SessionMode {
    SessionMode::Write
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevokeRequest {
    kind: SessionKind,
    resource_key: String,
    principal: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    ttl_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ControlRequest {
    kind: SessionKind,
    resource_key: String,
    #[serde(flatten)]
    command: SessionControlCommand,
}

fn is_admin_role(roles: &[String]) -> bool {
    roles
        .iter()
        .any(|role| matches!(role.as_str(), "owner" | "admin" | "cloud.admin"))
}

fn can_write_role(roles: &[String]) -> bool {
    roles.iter().any(|role| {
        matches!(
            role.as_str(),
            "owner" | "admin" | "member" | "cloud.admin" | "cloud.operator" | "cloud.reconciler"
        )
    })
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
        match call.path.as_str() {
            CAPABILITIES_PATH => Some(self.mint_session_capability(scope, call).await.into()),
            REVOKE_PATH => Some(self.revoke_session_principal(ctx, scope, call).await.into()),
            CONTROL_PATH => Some(self.dispatch_session_control(ctx, scope, call).await.into()),
            _ => None,
        }
    }

    async fn resolve_session_caller(
        &self,
        authorization: Option<String>,
        now: u64,
    ) -> Option<crate::core::SessionCaller> {
        self.cell
            .call(move |slot| {
                slot.core
                    .as_ref()
                    .and_then(|core| core.session_caller(authorization.as_deref(), now))
            })
            .await
            .ok()
            .flatten()
    }

    async fn mint_session_capability(&self, scope: &CellScope, call: &Call) -> rivetkit::Response {
        let now = now_ms();
        let Some(caller) = self
            .resolve_session_caller(call.authorization.clone(), now)
            .await
        else {
            return refusal(
                403,
                norn_api::refusal::codes::AUTHZ_DENIED,
                "permission",
                "caller is not authorized for this cell",
                "present a valid host token for this tenant scope",
                false,
            );
        };
        let Ok(req) = serde_json::from_str::<MintRequest>(call.body.as_deref().unwrap_or_default())
        else {
            return refusal(
                400,
                "session.invalid_request",
                "invalid",
                "malformed capability request",
                "send { kind, resourceKey, mode }",
                false,
            );
        };
        let address = match SessionAddress::new(
            req.kind,
            scope.org_id.clone(),
            scope.environment_id.clone(),
            req.resource_key.clone(),
        ) {
            Ok(addr) => addr,
            Err(reason) => {
                return refusal(
                    400,
                    "session.invalid_address",
                    "invalid",
                    "invalid session address",
                    &reason,
                    false,
                );
            }
        };
        let permitted = match req.mode {
            SessionMode::Read => !caller.roles.is_empty(),
            SessionMode::Write => can_write_role(&caller.roles),
            SessionMode::Admin => is_admin_role(&caller.roles),
        };
        if !permitted {
            return refusal(
                403,
                norn_api::refusal::codes::AUTHZ_DENIED,
                "permission",
                "role does not grant requested session mode",
                "request a lower mode or grant role authority in policy",
                false,
            );
        }
        self.sign_capability_response(&address, caller, &req, now)
    }

    fn sign_capability_response(
        &self,
        address: &SessionAddress,
        caller: SessionCaller,
        req: &MintRequest,
        now: u64,
    ) -> rivetkit::Response {
        let signer = match SessionSigner::from_config(&self.config) {
            Ok(signer) => signer,
            Err(denied) => {
                return refusal(
                    503,
                    denied.code(),
                    "host",
                    denied.message(),
                    "configure NORN_SESSION_KEY",
                    false,
                );
            }
        };
        let ttl = req
            .ttl_ms
            .unwrap_or(DEFAULT_CAPABILITY_LIFETIME_MS)
            .clamp(10_000, MAX_CAPABILITY_LIFETIME_MS);
        let exp_ms = now.saturating_add(ttl);
        let claims = SessionCapability {
            org_id: address.org_id.clone(),
            environment_id: address.environment_id.clone(),
            principal: caller.subject_id,
            kind: address.kind,
            resource: address.resource_key.clone(),
            mode: req.mode,
            marking_clearance: caller.markings.clone(),
            exp_ms,
            jti: uuid::Uuid::new_v4().to_string(),
        };
        let token = match signer.mint(claims, now) {
            Ok(token) => token,
            Err(denied) => {
                return refusal(
                    400,
                    denied.code(),
                    "invalid",
                    denied.message(),
                    "capability claims rejected",
                    false,
                );
            }
        };
        json_response(
            200,
            json!({
                "capability": token,
                "address": address.actor_key(),
                "expiresAtMs": exp_ms,
                "mode": req.mode.as_str(),
                "markingClearance": caller.markings,
            })
            .to_string(),
        )
    }

    async fn revoke_session_principal(
        &self,
        ctx: &Ctx<Self>,
        scope: &CellScope,
        call: &Call,
    ) -> rivetkit::Response {
        let now = now_ms();
        let Some(caller) = self
            .resolve_session_caller(call.authorization.clone(), now)
            .await
        else {
            return refusal(
                403,
                norn_api::refusal::codes::AUTHZ_DENIED,
                "permission",
                "caller is not authorized for this cell",
                "present a valid host token",
                false,
            );
        };
        let Ok(req) =
            serde_json::from_str::<RevokeRequest>(call.body.as_deref().unwrap_or_default())
        else {
            return refusal(
                400,
                "session.invalid_request",
                "invalid",
                "malformed revoke request",
                "send { kind, resourceKey, principal }",
                false,
            );
        };
        if !is_admin_role(&caller.roles) && caller.subject_id != req.principal {
            return refusal(
                403,
                norn_api::refusal::codes::AUTHZ_DENIED,
                "permission",
                "admin authority required to revoke another principal",
                "only admins or the principal themselves may revoke a session",
                false,
            );
        }
        let address = match SessionAddress::new(
            req.kind,
            scope.org_id.clone(),
            scope.environment_id.clone(),
            req.resource_key,
        ) {
            Ok(addr) => addr,
            Err(reason) => {
                return refusal(
                    400,
                    "session.invalid_address",
                    "invalid",
                    "invalid session address",
                    &reason,
                    false,
                );
            }
        };
        let command = SessionControlCommand::SessionKick {
            idempotency_key: format!("revoke:{}:{now}", uuid::Uuid::new_v4()),
            principal: req.principal,
            reason: req
                .reason
                .unwrap_or_else(|| "revoked by CellActor".to_owned()),
            ttl_ms: req.ttl_ms.unwrap_or(DEFAULT_CAPABILITY_LIFETIME_MS),
        };
        self.send_control_command(ctx, &address, &command, now)
            .await
    }

    async fn dispatch_session_control(
        &self,
        ctx: &Ctx<Self>,
        scope: &CellScope,
        call: &Call,
    ) -> rivetkit::Response {
        let now = now_ms();
        let Some(caller) = self
            .resolve_session_caller(call.authorization.clone(), now)
            .await
        else {
            return refusal(
                403,
                norn_api::refusal::codes::AUTHZ_DENIED,
                "permission",
                "caller is not authorized for this cell",
                "present a valid host token",
                false,
            );
        };
        if !is_admin_role(&caller.roles) {
            return refusal(
                403,
                norn_api::refusal::codes::AUTHZ_DENIED,
                "permission",
                "admin authority required for session control",
                "session control commands require admin role",
                false,
            );
        }
        let Ok(req) =
            serde_json::from_str::<ControlRequest>(call.body.as_deref().unwrap_or_default())
        else {
            return refusal(
                400,
                "session.invalid_request",
                "invalid",
                "malformed session control request",
                "send { kind, resourceKey, command, idempotency_key, ... }",
                false,
            );
        };
        let address = match SessionAddress::new(
            req.kind,
            scope.org_id.clone(),
            scope.environment_id.clone(),
            req.resource_key,
        ) {
            Ok(addr) => addr,
            Err(reason) => {
                return refusal(
                    400,
                    "session.invalid_address",
                    "invalid",
                    "invalid session address",
                    &reason,
                    false,
                );
            }
        };
        self.send_control_command(ctx, &address, &req.command, now)
            .await
    }

    async fn send_control_command(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        command: &SessionControlCommand,
        now: u64,
    ) -> rivetkit::Response {
        let signer = match SessionSigner::from_config(&self.config) {
            Ok(signer) => signer,
            Err(denied) => {
                return refusal(
                    503,
                    denied.code(),
                    "host",
                    denied.message(),
                    "configure NORN_SESSION_KEY",
                    false,
                );
            }
        };
        let client = match ctx.client() {
            Ok(client) => client,
            Err(error) => {
                return refusal(
                    503,
                    "host.unavailable",
                    "host",
                    "actor client unavailable",
                    &format!("{error:#}"),
                    true,
                );
            }
        };
        match dispatch_control_to_session(&client, &signer, address, command, now).await {
            Ok(reply) => json_response(200, serde_json::to_string(&reply).unwrap_or_default()),
            Err(error) => refusal(
                503,
                "session.control_failed",
                "host",
                "could not deliver session control command",
                &format!("{error:#}"),
                true,
            ),
        }
    }
}
