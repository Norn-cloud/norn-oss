//! Cell-side session authority route handlers (`/v1/sessions/capabilities`,
//! `/v1/sessions/revoke`, `/v1/sessions/control`).

use http::StatusCode;
use norn_api::scope::CellScope;
use serde::Deserialize;
use serde_json::json;

use crate::http::refusal_body;
use crate::runtime::ActorDispatcher;

use super::bridge::{SessionControlCommand, dispatch_control_to_session};
use super::capability::{
    CapabilityDenied, DEFAULT_CAPABILITY_LIFETIME_MS, MAX_CAPABILITY_LIFETIME_MS,
    SessionCapability, SessionMode, SessionSigner,
};
use super::frame::{SessionAddress, SessionKind};

/// Route path for minting signed `SessionActor` capabilities on `CellActor`.
pub const CAPABILITIES_PATH: &str = "/v1/sessions/capabilities";
/// Route path for live principal revocation on `CellActor`.
pub const REVOKE_PATH: &str = "/v1/sessions/revoke";
/// Route path for outbound Cell -> Session control commands.
pub const CONTROL_PATH: &str = "/v1/sessions/control";

/// Verified caller identity and IFC marking clearance resolved by a Cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSessionCaller {
    /// Authenticated principal subject identifier.
    pub subject_id: String,
    /// Verified role set within this cell scope.
    pub roles: Vec<String>,
    /// Markings this principal is permitted to reveal under active policy.
    pub markings: Vec<String>,
}

/// Platform-neutral JSON reply produced by a session authority handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityReply {
    /// HTTP status code.
    pub status: u16,
    /// JSON body string.
    pub body: String,
}

impl AuthorityReply {
    fn json(status: u16, body: String) -> Self {
        Self { status, body }
    }

    fn refusal(
        status: StatusCode,
        code: &str,
        category: &str,
        message: &str,
        explanation: &str,
        retryable: bool,
    ) -> Self {
        Self {
            status: status.as_u16(),
            body: refusal_body(code, category, message, explanation, retryable),
        }
    }
}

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

/// Whether `roles` contains an administrative role.
#[must_use]
pub fn is_admin_role(roles: &[String]) -> bool {
    roles
        .iter()
        .any(|role| matches!(role.as_str(), "owner" | "admin" | "cloud.admin"))
}

/// Whether `roles` contains a write-capable role.
#[must_use]
pub fn can_write_role(roles: &[String]) -> bool {
    roles.iter().any(|role| {
        matches!(
            role.as_str(),
            "owner" | "admin" | "member" | "cloud.admin" | "cloud.operator" | "cloud.reconciler"
        )
    })
}

/// Handle `POST /v1/sessions/capabilities` given the resolved caller, signer, and unique `jti`.
#[must_use]
pub fn mint_capability(
    scope: &CellScope,
    caller: Option<VerifiedSessionCaller>,
    body: &str,
    signer: Result<SessionSigner, CapabilityDenied>,
    jti: String,
    now_ms: u64,
) -> AuthorityReply {
    let Some(caller) = caller else {
        return AuthorityReply::refusal(
            StatusCode::FORBIDDEN,
            norn_api::refusal::codes::AUTHZ_DENIED,
            "permission",
            "caller is not authorized for this cell",
            "present a valid host token for this tenant scope",
            false,
        );
    };
    let Ok(req) = serde_json::from_str::<MintRequest>(body) else {
        return AuthorityReply::refusal(
            StatusCode::BAD_REQUEST,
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
            return AuthorityReply::refusal(
                StatusCode::BAD_REQUEST,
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
        return AuthorityReply::refusal(
            StatusCode::FORBIDDEN,
            norn_api::refusal::codes::AUTHZ_DENIED,
            "permission",
            "role does not grant requested session mode",
            "request a lower mode or grant role authority in policy",
            false,
        );
    }
    sign_capability_reply(&address, caller, &req, signer, jti, now_ms)
}

fn sign_capability_reply(
    address: &SessionAddress,
    caller: VerifiedSessionCaller,
    req: &MintRequest,
    signer: Result<SessionSigner, CapabilityDenied>,
    jti: String,
    now_ms: u64,
) -> AuthorityReply {
    let signer = match signer {
        Ok(signer) => signer,
        Err(denied) => {
            return AuthorityReply::refusal(
                StatusCode::SERVICE_UNAVAILABLE,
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
    let exp_ms = now_ms.saturating_add(ttl);
    let claims = SessionCapability {
        org_id: address.org_id.clone(),
        environment_id: address.environment_id.clone(),
        principal: caller.subject_id,
        kind: address.kind,
        resource: address.resource_key.clone(),
        mode: req.mode,
        marking_clearance: caller.markings.clone(),
        exp_ms,
        jti,
    };
    let token = match signer.mint(claims, now_ms) {
        Ok(token) => token,
        Err(denied) => {
            return AuthorityReply::refusal(
                StatusCode::BAD_REQUEST,
                denied.code(),
                "invalid",
                denied.message(),
                "capability claims rejected",
                false,
            );
        }
    };
    AuthorityReply::json(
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

/// Handle `POST /v1/sessions/revoke` by verifying authority and dispatching a signed kick.
pub async fn revoke_principal(
    dispatcher: &dyn ActorDispatcher,
    scope: &CellScope,
    caller: Option<VerifiedSessionCaller>,
    body: &str,
    signer: Result<SessionSigner, CapabilityDenied>,
    idempotency_key: String,
    now_ms: u64,
) -> AuthorityReply {
    let Some(caller) = caller else {
        return AuthorityReply::refusal(
            StatusCode::FORBIDDEN,
            norn_api::refusal::codes::AUTHZ_DENIED,
            "permission",
            "caller is not authorized for this cell",
            "present a valid host token",
            false,
        );
    };
    let Ok(req) = serde_json::from_str::<RevokeRequest>(body) else {
        return AuthorityReply::refusal(
            StatusCode::BAD_REQUEST,
            "session.invalid_request",
            "invalid",
            "malformed revoke request",
            "send { kind, resourceKey, principal }",
            false,
        );
    };
    if !is_admin_role(&caller.roles) && caller.subject_id != req.principal {
        return AuthorityReply::refusal(
            StatusCode::FORBIDDEN,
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
            return AuthorityReply::refusal(
                StatusCode::BAD_REQUEST,
                "session.invalid_address",
                "invalid",
                "invalid session address",
                &reason,
                false,
            );
        }
    };
    let command = SessionControlCommand::SessionKick {
        idempotency_key,
        principal: req.principal,
        reason: req
            .reason
            .unwrap_or_else(|| "revoked by CellActor".to_owned()),
        ttl_ms: req.ttl_ms.unwrap_or(DEFAULT_CAPABILITY_LIFETIME_MS),
    };
    deliver_control(dispatcher, signer, &address, &command, now_ms).await
}

/// Handle `POST /v1/sessions/control` by verifying admin authority and dispatching a signed command.
pub async fn dispatch_control(
    dispatcher: &dyn ActorDispatcher,
    scope: &CellScope,
    caller: Option<VerifiedSessionCaller>,
    body: &str,
    signer: Result<SessionSigner, CapabilityDenied>,
    now_ms: u64,
) -> AuthorityReply {
    let Some(caller) = caller else {
        return AuthorityReply::refusal(
            StatusCode::FORBIDDEN,
            norn_api::refusal::codes::AUTHZ_DENIED,
            "permission",
            "caller is not authorized for this cell",
            "present a valid host token",
            false,
        );
    };
    if !is_admin_role(&caller.roles) {
        return AuthorityReply::refusal(
            StatusCode::FORBIDDEN,
            norn_api::refusal::codes::AUTHZ_DENIED,
            "permission",
            "admin authority required for session control",
            "session control commands require admin role",
            false,
        );
    }
    let Ok(req) = serde_json::from_str::<ControlRequest>(body) else {
        return AuthorityReply::refusal(
            StatusCode::BAD_REQUEST,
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
            return AuthorityReply::refusal(
                StatusCode::BAD_REQUEST,
                "session.invalid_address",
                "invalid",
                "invalid session address",
                &reason,
                false,
            );
        }
    };
    deliver_control(dispatcher, signer, &address, &req.command, now_ms).await
}

async fn deliver_control(
    dispatcher: &dyn ActorDispatcher,
    signer: Result<SessionSigner, CapabilityDenied>,
    address: &SessionAddress,
    command: &SessionControlCommand,
    now_ms: u64,
) -> AuthorityReply {
    let signer = match signer {
        Ok(signer) => signer,
        Err(denied) => {
            return AuthorityReply::refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                denied.code(),
                "host",
                denied.message(),
                "configure NORN_SESSION_KEY",
                false,
            );
        }
    };
    match dispatch_control_to_session(dispatcher, &signer, address, command, now_ms).await {
        Ok(reply) => AuthorityReply::json(200, serde_json::to_string(&reply).unwrap_or_default()),
        Err(error) => AuthorityReply::refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "session.control_failed",
            "host",
            "could not deliver session control command",
            &format!("{error:#}"),
            true,
        ),
    }
}
