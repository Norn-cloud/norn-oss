//! Portable universal governed realtime `SessionEngine<W: WsTransport>`.
//!
//! Serves CRDT rooms, ephemeral presence, external connectors, and resumable
//! streams over any [`ActorSql`] (Primitive 1), [`ActorDispatcher`] (Primitive 2),
//! and [`WsTransport`] (Primitive 4).

pub mod authority;
pub mod bridge;
pub mod capability;
pub mod crdt;
pub mod frame;
pub mod presence;
pub mod store;
mod ws;
mod ws_ops;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use anyhow::{Result, anyhow};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http::{HeaderMap, Method, StatusCode};
use serde_json::json;
use tokio::sync::Mutex;

use crate::http::refusal_body;
use crate::runtime::{ActorResponse, ActorSql, Clock, WsTransport};
use crate::telemetry::{TelemetryEvent, TelemetryEventKind, TelemetrySink};

use self::bridge::{
    ControlDisposition, SESSION_CONTROL_PATH, SESSION_CONTROL_SIG_HEADER, SESSION_STATUS_PATH,
    SessionControlCommand, SessionControlReply,
};
use self::capability::{CapabilityDenied, SessionCapability, SessionSigner};
use self::crdt::{CrdtDriver, LoroWireDriver};
use self::frame::{MAX_OPS_PER_SECOND, SessionAddress, SessionFrame};
use self::presence::PresenceMap;

/// Maximum control request body accepted on `/_session/control`.
const MAX_CONTROL_BODY: usize = 64 * 1024;

/// Configuration injected into a [`SessionEngine`].
pub struct SessionConfig {
    /// Signer factory resolving the host's session capability HMAC key.
    pub signer: Arc<dyn Fn() -> Result<SessionSigner, CapabilityDenied> + Send + Sync>,
    /// Telemetry sink receiving strictly IFC-safe structural lifecycle events.
    pub telemetry: Arc<dyn TelemetrySink>,
    /// Injected wall-clock source returning Unix milliseconds.
    pub clock: Clock,
}

#[derive(Debug)]
pub(super) struct RateBucket {
    pub(super) window_start_ms: u64,
    pub(super) used: u32,
}

impl RateBucket {
    pub(super) fn allow(&mut self, now: u64) -> bool {
        if now.saturating_sub(self.window_start_ms) >= 1000 {
            self.window_start_ms = now;
            self.used = 0;
        }
        if self.used >= MAX_OPS_PER_SECOND {
            return false;
        }
        self.used = self.used.saturating_add(1);
        true
    }
}

pub(super) struct Peer<W: WsTransport> {
    pub(super) id: u64,
    pub(super) label: String,
    pub(super) ws: W,
    pub(super) first_frame_seen: bool,
    pub(super) capability: Option<SessionCapability>,
    pub(super) bridge_authorization: Option<String>,
    pub(super) rate: RateBucket,
}

pub(super) struct SessionState<W: WsTransport> {
    pub(super) address: Option<SessionAddress>,
    pub(super) locked: bool,
    pub(super) seq: u64,
    pub(super) uncompacted_ops: u32,
    pub(super) checkpoint_rev: u64,
    pub(super) checkpoint_digest: String,
    pub(super) driver: Box<dyn CrdtDriver>,
    pub(super) presence: PresenceMap,
    pub(super) revocations: BTreeMap<String, (String, u64, u64)>,
    pub(super) peers: BTreeMap<u64, Peer<W>>,
}

impl<W: WsTransport> Default for SessionState<W> {
    fn default() -> Self {
        Self {
            address: None,
            locked: false,
            seq: 0,
            uncompacted_ops: 0,
            checkpoint_rev: 0,
            checkpoint_digest: String::new(),
            driver: Box::new(LoroWireDriver::new()),
            presence: PresenceMap::default(),
            revocations: BTreeMap::new(),
            peers: BTreeMap::new(),
        }
    }
}

/// Platform-neutral state machine for one universal `SessionActor`.
pub struct SessionEngine<W: WsTransport> {
    pub(super) signer: Arc<dyn Fn() -> Result<SessionSigner, CapabilityDenied> + Send + Sync>,
    pub(super) telemetry: Arc<dyn TelemetrySink>,
    pub(super) clock: Clock,
    pub(super) state: Mutex<SessionState<W>>,
    pub(super) control_lock: Mutex<()>,
    pub(super) checkpoint_lock: Mutex<()>,
    pub(super) next_peer: AtomicU64,
}

impl<W: WsTransport> std::fmt::Debug for SessionEngine<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionEngine")
            .field("telemetry", &self.telemetry.sink_name())
            .finish_non_exhaustive()
    }
}

pub(super) fn send_frame<W: WsTransport>(ws: &W, frame: &SessionFrame) {
    if let Ok(text) = frame.to_wire_text() {
        ws.send_text(text);
    }
}

fn json_reply(status: StatusCode, body: String) -> ActorResponse {
    ActorResponse::json(status, body)
}

fn refusal_reply(
    status: StatusCode,
    code: &str,
    category: &str,
    message: &str,
    explanation: &str,
    retryable: bool,
) -> ActorResponse {
    ActorResponse::json(
        status,
        refusal_body(code, category, message, explanation, retryable),
    )
}

impl<W: WsTransport> SessionEngine<W> {
    /// Create a fresh unhydrated session engine.
    #[must_use]
    pub fn new(config: SessionConfig) -> Self {
        Self {
            signer: config.signer,
            telemetry: config.telemetry,
            clock: config.clock,
            state: Mutex::new(SessionState::default()),
            control_lock: Mutex::new(()),
            checkpoint_lock: Mutex::new(()),
            next_peer: AtomicU64::new(1),
        }
    }

    /// Current wall clock timestamp in Unix milliseconds.
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    /// Resolve the active session capability signer.
    pub fn signer(&self) -> Result<SessionSigner, CapabilityDenied> {
        (self.signer)()
    }

    /// Hydrate durable state from `sql` once per wake cycle for `raw_key`.
    pub async fn ensure_hydrated(
        &self,
        sql: &dyn ActorSql,
        raw_key: &str,
    ) -> Result<SessionAddress> {
        {
            let state = self.state.lock().await;
            if let Some(address) = &state.address {
                return Ok(address.clone());
            }
        }
        let address = SessionAddress::parse_actor_key(raw_key).map_err(anyhow::Error::msg)?;
        store::ensure_schema(sql, &address.actor_key()).await?;
        let loaded = store::hydrate(sql, self.now_ms()).await?;
        let mut driver: Box<dyn CrdtDriver> = Box::new(LoroWireDriver::new());
        if let Some(snapshot) = &loaded.crdt_snapshot {
            let _report = driver
                .apply_snapshot(snapshot)
                .map_err(|err| anyhow!("hydrate CRDT snapshot: {err}"))?;
        }
        for (_seq, payload) in &loaded.crdt_ops {
            let _report = driver
                .apply_update(payload)
                .map_err(|err| anyhow!("hydrate CRDT op: {err}"))?;
        }
        let mut state = self.state.lock().await;
        if state.address.is_none() {
            state.address = Some(address.clone());
            state.locked = loaded.locked;
            state.seq = loaded.seq;
            state.uncompacted_ops = u32::try_from(loaded.crdt_ops.len()).unwrap_or(u32::MAX);
            state.checkpoint_rev = loaded.checkpoint_rev;
            state.checkpoint_digest = loaded.checkpoint_digest;
            state.driver = driver;
            state.revocations = loaded.revocations;
        }
        Ok(address)
    }

    /// Clear ephemeral presence and compact uncompacted CRDT ops before actor sleep.
    pub async fn on_sleep(&self, sql: &dyn ActorSql) {
        let pending_compact = {
            let mut state = self.state.lock().await;
            state.presence.clear();
            if state.uncompacted_ops > 0 {
                let ops = state.uncompacted_ops;
                let seq = state.seq;
                state
                    .driver
                    .export_snapshot()
                    .ok()
                    .map(|snap| (snap, seq, ops))
            } else {
                None
            }
        };
        if let Some((snapshot, seq, ops)) = pending_compact {
            match store::compact_crdt_snapshot(sql, &snapshot, seq).await {
                Ok(()) => {
                    let mut state = self.state.lock().await;
                    state.uncompacted_ops = state.uncompacted_ops.saturating_sub(ops);
                }
                Err(error) => {
                    tracing::warn!(
                        error = %format!("{error:#}"),
                        "CRDT snapshot compaction before sleep failed"
                    );
                }
            }
        }
    }

    /// Handle an internal HTTP request (`GET /_session/status`, `POST /_session/control`).
    pub async fn handle_http(
        &self,
        sql: &dyn ActorSql,
        raw_key: &str,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
        body: &[u8],
    ) -> ActorResponse {
        let address = match self.ensure_hydrated(sql, raw_key).await {
            Ok(address) => address,
            Err(error) => {
                return refusal_reply(
                    StatusCode::BAD_REQUEST,
                    "session.invalid_address",
                    "invalid",
                    "invalid session actor address",
                    &format!("{error:#}"),
                    false,
                );
            }
        };
        if path == SESSION_STATUS_PATH && *method == Method::GET {
            let state = self.state.lock().await;
            return json_reply(
                StatusCode::OK,
                json!({
                    "address": address.actor_key(),
                    "kind": address.kind,
                    "locked": state.locked,
                    "seq": state.seq,
                    "checkpointRev": state.checkpoint_rev,
                    "checkpointDigest": state.checkpoint_digest,
                    "peerCount": u32::try_from(state.peers.len()).unwrap_or(u32::MAX),
                    "peakPeers": state.presence.peak_peers(),
                    "driver": state.driver.driver_name(),
                })
                .to_string(),
            );
        }
        if path == SESSION_CONTROL_PATH && *method == Method::POST {
            return self.handle_control(sql, &address, headers, body).await;
        }
        refusal_reply(
            StatusCode::NOT_FOUND,
            "route.not_found",
            "not_found",
            "session route not found",
            "connect with WebSocket norn.session.v1 or POST /_session/control",
            false,
        )
    }

    async fn handle_control(
        &self,
        sql: &dyn ActorSql,
        address: &SessionAddress,
        headers: &HeaderMap,
        body: &[u8],
    ) -> ActorResponse {
        let now = self.now_ms();
        let command = match self.parse_control_request(address, headers, body, now) {
            Ok(command) => command,
            Err(response) => return *response,
        };
        let _control_guard = self.control_lock.lock().await;
        let idem_key = command.idempotency_key().to_owned();
        let kind_label = command.kind_label();
        let seen = match store::has_outbound_command(sql, &idem_key).await {
            Ok(seen) => seen,
            Err(error) => {
                return refusal_reply(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "host.unavailable",
                    "host",
                    "could not check control command deduplication",
                    &format!("{error:#}"),
                    true,
                );
            }
        };
        if seen {
            let locked = self.state.lock().await.locked;
            return json_reply(
                StatusCode::OK,
                serde_json::to_string(&SessionControlReply {
                    disposition: ControlDisposition::Deduplicated,
                    kicked_peers: 0,
                    locked,
                })
                .unwrap_or_default(),
            );
        }
        let reply = match self.apply_control_command(sql, address, command, now).await {
            Ok(reply) => reply,
            Err(response) => return *response,
        };
        if let Err(error) = store::record_outbound_command(sql, &idem_key, kind_label, now).await {
            tracing::warn!(
                error = %format!("{error:#}"),
                "failed to persist outbound control idempotency key after apply"
            );
        }
        json_reply(
            StatusCode::OK,
            serde_json::to_string(&reply).unwrap_or_default(),
        )
    }

    fn parse_control_request(
        &self,
        address: &SessionAddress,
        headers: &HeaderMap,
        body: &[u8],
        now: u64,
    ) -> Result<SessionControlCommand, Box<ActorResponse>> {
        if body.len() > MAX_CONTROL_BODY {
            return Err(Box::new(refusal_reply(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request.too_large",
                "limit",
                "control body too large",
                "keep session control commands within 64 KiB",
                false,
            )));
        }
        let signer = self.signer().map_err(|denied| {
            Box::new(refusal_reply(
                StatusCode::SERVICE_UNAVAILABLE,
                denied.code(),
                "host",
                denied.message(),
                "configure NORN_SESSION_KEY",
                false,
            ))
        })?;
        let sig = headers
            .get(SESSION_CONTROL_SIG_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if let Err(denied) = signer.verify_control(sig, &address.actor_key(), body, now) {
            self.telemetry.emit(
                TelemetryEvent::structural(
                    TelemetryEventKind::ActionRefused,
                    now,
                    &address.scope_key(),
                    address.kind.as_str(),
                    &address.resource_key,
                )
                .with_refusal_code(denied.code()),
            );
            return Err(Box::new(refusal_reply(
                StatusCode::FORBIDDEN,
                denied.code(),
                "permission",
                denied.message(),
                "control envelope signature required",
                false,
            )));
        }
        serde_json::from_slice::<SessionControlCommand>(body).map_err(|_err| {
            Box::new(refusal_reply(
                StatusCode::BAD_REQUEST,
                "session.invalid_control",
                "invalid",
                "malformed session control command",
                "send valid SessionControlCommand JSON",
                false,
            ))
        })
    }

    async fn apply_control_command(
        &self,
        sql: &dyn ActorSql,
        address: &SessionAddress,
        command: SessionControlCommand,
        now: u64,
    ) -> Result<SessionControlReply, Box<ActorResponse>> {
        let reply = match command {
            SessionControlCommand::SessionKick {
                principal,
                reason,
                ttl_ms,
                ..
            } => {
                let kicked = self
                    .revoke_principal(sql, address, &principal, &reason, ttl_ms, now)
                    .await
                    .map_err(|error| {
                        Box::new(refusal_reply(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "host.unavailable",
                            "host",
                            "could not persist session revocation",
                            &format!("{error:#}"),
                            true,
                        ))
                    })?;
                let locked = self.state.lock().await.locked;
                SessionControlReply {
                    disposition: ControlDisposition::Applied,
                    kicked_peers: kicked,
                    locked,
                }
            }
            SessionControlCommand::CrdtLock { locked, reason, .. } => {
                if let Err(error) = store::set_locked(sql, locked).await {
                    return Err(Box::new(refusal_reply(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "host.unavailable",
                        "host",
                        "could not persist lock state",
                        &format!("{error:#}"),
                        true,
                    )));
                }
                let sockets: Vec<W> = {
                    let mut state = self.state.lock().await;
                    state.locked = locked;
                    state
                        .peers
                        .values()
                        .filter(|peer| peer.capability.as_ref().is_some_and(|cap| cap.exp_ms > now))
                        .map(|peer| peer.ws.clone())
                        .collect()
                };
                if locked {
                    let notice = SessionFrame::error("session.locked", reason, false);
                    for ws in sockets {
                        send_frame(&ws, &notice);
                    }
                }
                SessionControlReply {
                    disposition: ControlDisposition::Applied,
                    kicked_peers: 0,
                    locked,
                }
            }
            SessionControlCommand::ConnectorSend {
                idempotency_key,
                channel,
                payload,
            } => {
                self.apply_connector_send(sql, address, idempotency_key, channel, payload, now)
                    .await?
            }
        };
        Ok(reply)
    }

    async fn apply_connector_send(
        &self,
        sql: &dyn ActorSql,
        address: &SessionAddress,
        idempotency_key: String,
        channel: String,
        payload: serde_json::Value,
        now: u64,
    ) -> Result<SessionControlReply, Box<ActorResponse>> {
        let encoded = json!({ "channel": channel, "payload": payload }).to_string();
        let payload_bytes = encoded.as_bytes();
        let candidate_seq = self.state.lock().await.seq.saturating_add(1);
        if let Err(error) = store::advance_seq(sql, candidate_seq).await {
            return Err(Box::new(refusal_reply(
                StatusCode::SERVICE_UNAVAILABLE,
                "host.unavailable",
                "host",
                "could not persist connector sequence",
                &format!("{error:#}"),
                true,
            )));
        }
        let (seq, sockets, locked): (u64, Vec<W>, bool) = {
            let mut state = self.state.lock().await;
            state.seq = state.seq.max(candidate_seq);
            let targets = state
                .peers
                .values()
                .filter(|peer| peer.capability.as_ref().is_some_and(|cap| cap.exp_ms > now))
                .map(|peer| peer.ws.clone())
                .collect();
            (state.seq, targets, state.locked)
        };
        let frame = SessionFrame::Op {
            op_id: idempotency_key,
            payload_b64: URL_SAFE_NO_PAD.encode(payload_bytes),
            seq,
        };
        for ws in sockets {
            send_frame(&ws, &frame);
        }
        self.telemetry.emit(
            TelemetryEvent::structural(
                TelemetryEventKind::ConnectorEvent,
                now,
                &address.scope_key(),
                address.kind.as_str(),
                &address.resource_key,
            )
            .with_metrics(u64::try_from(payload_bytes.len()).unwrap_or(u64::MAX), 0, 0),
        );
        Ok(SessionControlReply {
            disposition: ControlDisposition::Applied,
            kicked_peers: 0,
            locked,
        })
    }

    /// Persist a principal revocation and immediately kick all connected sockets
    /// belonging to `principal`.
    pub async fn revoke_principal(
        &self,
        sql: &dyn ActorSql,
        address: &SessionAddress,
        principal: &str,
        reason: &str,
        ttl_ms: u64,
        now: u64,
    ) -> Result<u32> {
        let clamped_ttl = ttl_ms.clamp(60_000, capability::MAX_CAPABILITY_LIFETIME_MS);
        let expires_at = now.saturating_add(clamped_ttl);
        store::record_revocation(sql, principal, reason, now, expires_at).await?;
        let to_kick: Vec<(u64, W)> = {
            let mut state = self.state.lock().await;
            state
                .revocations
                .insert(principal.to_owned(), (reason.to_owned(), now, expires_at));
            state.presence.remove_principal(principal);
            let ids: Vec<u64> = state
                .peers
                .iter()
                .filter(|(_, peer)| {
                    peer.capability
                        .as_ref()
                        .is_some_and(|cap| cap.principal == principal)
                })
                .map(|(id, _)| *id)
                .collect();
            let mut kicked = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(peer) = state.peers.remove(&id) {
                    kicked.push((id, peer.ws));
                }
            }
            kicked
        };
        let frame = SessionFrame::Revoke {
            principal: principal.to_owned(),
            reason: reason.to_owned(),
            revoked_at_ms: now,
        };
        let count = u32::try_from(to_kick.len()).unwrap_or(u32::MAX);
        for (_id, ws) in to_kick {
            send_frame(&ws, &frame);
            ws.close(Some(4403), Some("session revoked".to_owned()))
                .await;
        }
        self.telemetry.emit(
            TelemetryEvent::structural(
                TelemetryEventKind::SessionDisconnected,
                now,
                &address.scope_key(),
                address.kind.as_str(),
                &address.resource_key,
            )
            .with_principal(principal)
            .with_refusal_code("session.revoked"),
        );
        Ok(count)
    }
}
