//! Governed bidirectional bridge between `SessionActor` and `CellActor`.
//!
//! - **Inbound (`Session → Cell`):** Semantic CRDT checkpoints (`doc.checkpoint` or a declared
//!   action) and deduplicated connector events (`connector.receive_event`) dispatch real
//!   idempotent Norn actions to `CellActor` over `rivetkit::client::Client` (`POST /v1/actions/{id}`).
//! - **Outbound (`Cell → Session`):** Cell outbox commands (`connector.send`, `crdt.lock`,
//!   `session.kick`) are HMAC-signed with [`SessionSigner::sign_control`] and delivered
//!   idempotently to `SessionActor`'s internal control endpoint (`/_session/control`).

use anyhow::{Context as _, Result};
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method};
use norn_api::scope::CellScope;
use rivetkit::client::{Client, GetOrCreateOptions};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actor::{CELL_ACTOR, CELL_HEADER, cell_key};
use crate::egress::read_bounded;

use super::SESSION_ACTOR;
use super::capability::SessionSigner;
use super::frame::SessionAddress;

/// Internal `SessionActor` HTTP control route driven by `CellActor`.
pub const SESSION_CONTROL_PATH: &str = "/_session/control";
/// Internal `SessionActor` status inspection route.
pub const SESSION_STATUS_PATH: &str = "/_session/status";
/// Signature header authenticating `CellActor → SessionActor` control calls.
pub const SESSION_CONTROL_SIG_HEADER: &str = "x-norn-session-sig";
/// Default action id invoked when a connector session delivers an inbound event.
pub const DEFAULT_CONNECTOR_RECEIVE_ACTION: &str = "connector.receive_event";
/// Default action id invoked when a CRDT session commits a semantic checkpoint.
pub const DEFAULT_CHECKPOINT_ACTION: &str = "doc.checkpoint";
/// Maximum control or action reply bytes read across the internal actor bridge.
const MAX_BRIDGE_REPLY_BYTES: usize = 256 * 1024;

/// Outbound command dispatched from `CellActor` (outbox or revocation) to `SessionActor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum SessionControlCommand {
    /// Deliver an outbound message or frame through a long-lived connector session.
    ConnectorSend {
        /// Stable idempotency key from the Cell outbox row.
        idempotency_key: String,
        /// Logical channel or recipient handle inside the connector session.
        channel: String,
        /// Connector-specific outbound payload.
        payload: Value,
    },
    /// Lock or unlock a collaborative CRDT room (e.g. when a document transitions to Approved).
    CrdtLock {
        /// Stable idempotency key from the Cell commit/outbox.
        idempotency_key: String,
        /// Target lock state.
        locked: bool,
        /// Human-readable reason for the lock change.
        reason: String,
    },
    /// Immediately revoke and kick every socket belonging to `principal`.
    SessionKick {
        /// Stable idempotency key for this revocation event.
        idempotency_key: String,
        /// Revoked principal subject id.
        principal: String,
        /// Human-readable revocation reason.
        reason: String,
        /// How long the revocation remains cached (milliseconds).
        ttl_ms: u64,
    },
}

impl SessionControlCommand {
    /// Idempotency key carried by this control command.
    #[must_use]
    pub fn idempotency_key(&self) -> &str {
        match self {
            Self::ConnectorSend {
                idempotency_key, ..
            }
            | Self::CrdtLock {
                idempotency_key, ..
            }
            | Self::SessionKick {
                idempotency_key, ..
            } => idempotency_key,
        }
    }

    /// Stable command kind label for storage/telemetry.
    #[must_use]
    pub const fn kind_label(&self) -> &'static str {
        match self {
            Self::ConnectorSend { .. } => "connector.send",
            Self::CrdtLock { .. } => "crdt.lock",
            Self::SessionKick { .. } => "session.kick",
        }
    }
}

/// Outcome of applying an idempotent control command on `SessionActor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlDisposition {
    /// Command executed freshly on the session.
    Applied,
    /// Command's idempotency key had already been applied.
    Deduplicated,
}

/// Reply returned by `SessionActor`'s `/_session/control` endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionControlReply {
    /// Whether the command ran freshly or was deduplicated.
    pub disposition: ControlDisposition,
    /// Number of connected peer sockets kicked by this command.
    pub kicked_peers: u32,
    /// Resulting session lock state.
    pub locked: bool,
}

/// Outcome of an inbound `SessionActor → CellActor` action dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellActionOutcome {
    /// HTTP status returned by `CellActor`.
    pub status: u16,
    /// Extracted Norn refusal code when `status >= 400`.
    pub refusal_code: Option<String>,
    /// Raw JSON reply body.
    pub body: String,
}

impl CellActionOutcome {
    /// Whether `CellActor` committed or accepted the action cleanly.
    #[must_use]
    pub const fn committed(&self) -> bool {
        self.status >= 200 && self.status < 300
    }
}

/// Dispatch an idempotent semantic checkpoint or connector event action to the owning `CellActor`.
///
/// # Errors
/// Returns a transport error if the Rivet gateway call to `CellActor` fails.
pub async fn dispatch_cell_action(
    client: &Client,
    address: &SessionAddress,
    action_id: &str,
    idempotency_key: &str,
    authorization: Option<&str>,
    input: Value,
) -> Result<CellActionOutcome> {
    let scope = CellScope {
        org_id: address.org_id.clone(),
        environment_id: address.environment_id.clone(),
    };
    let handle = client
        .get_or_create(
            CELL_ACTOR,
            vec![cell_key(&scope)],
            GetOrCreateOptions::default(),
        )
        .context("resolve owning CellActor")?;
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    let scope_header = json!([scope.org_id, scope.environment_id]).to_string();
    if let Ok(value) = HeaderValue::from_str(&scope_header) {
        headers.insert(CELL_HEADER, value);
    }
    if let Some(auth) = authorization
        && let Ok(value) = HeaderValue::from_str(auth)
    {
        headers.insert("authorization", value);
    }
    let body = json!({
        "idempotencyKey": idempotency_key,
        "input": input,
    })
    .to_string();
    if !super::frame::valid_action_id(action_id) {
        anyhow::bail!("invalid bridged action_id");
    }
    let path = format!("/v1/actions/{action_id}");
    let response = handle
        .fetch(&path, Method::POST, headers, Some(Bytes::from(body)))
        .await
        .context("dispatch bridged action to CellActor")?;
    let status = response.status().as_u16();
    let bytes = read_bounded(response, MAX_BRIDGE_REPLY_BYTES)
        .await
        .unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let refusal_code = if status >= 400 {
        serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|val| val.get("code").and_then(Value::as_str).map(str::to_owned))
            .or_else(|| Some(format!("http.{status}")))
    } else {
        None
    };
    Ok(CellActionOutcome {
        status,
        refusal_code,
        body: text,
    })
}

/// Send a signed, idempotent outbound control command from `CellActor` to `SessionActor`.
///
/// # Errors
/// Returns a transport or decoding error when `SessionActor` cannot be reached.
pub async fn dispatch_control_to_session(
    client: &Client,
    signer: &SessionSigner,
    address: &SessionAddress,
    command: &SessionControlCommand,
    now_ms: u64,
) -> Result<SessionControlReply> {
    let key = address.actor_key();
    let body = serde_json::to_string(command).context("encode session control command")?;
    let sig = signer.sign_control(&key, now_ms, body.as_bytes());
    let handle = client
        .get_or_create(SESSION_ACTOR, vec![key], GetOrCreateOptions::default())
        .context("resolve target SessionActor")?;
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    if let Ok(value) = HeaderValue::from_str(&sig) {
        headers.insert(SESSION_CONTROL_SIG_HEADER, value);
    }
    let response = handle
        .fetch(
            SESSION_CONTROL_PATH,
            Method::POST,
            headers,
            Some(Bytes::from(body)),
        )
        .await
        .context("deliver control command to SessionActor")?;
    let status = response.status().as_u16();
    let bytes = read_bounded(response, MAX_BRIDGE_REPLY_BYTES)
        .await
        .unwrap_or_default();
    if status >= 400 {
        anyhow::bail!(
            "SessionActor refused control command with status {status}: {}",
            String::from_utf8_lossy(&bytes)
        );
    }
    serde_json::from_slice(&bytes).context("decode SessionControlReply")
}
