//! Universal Governed `SessionActor` on Rivet Actors.
//!
//! One hibernatable, governed stateful realtime plane addressed as
//! `session/{kind}/{orgId}/{envId}/{resourceKey}` covering:
//! - Collaborative Loro-compatible CRDT rooms ([`crdt::CrdtDriver`])
//! - Sub-5ms RAM-only ephemeral presence, cursors, and typing ([`presence::PresenceMap`])
//! - Long-lived external connectors with durable dedupe windows ([`store`])
//! - Resumable ordered streams with persisted sequence cursors ([`store`])
//! - Signed capability handshake and live principal revocation ([`capability`])
//! - Pluggable, strictly IFC-safe telemetry via [`crate::telemetry::TelemetrySink`]
//! - Bidirectional governed bridging with `CellActor` ([`bridge`])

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
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rivetkit::action::Raw;
use rivetkit::{Actor, ActorHttpResponse, Ctx, Request, Response, WebSocket, WsMessage};
use serde_json::json;
use tokio::sync::Mutex;

use crate::actor::{json_response, now_ms, refusal};
use crate::config::HostConfig;
use crate::telemetry::{TelemetryEvent, TelemetryEventKind, TelemetrySink, build_sink};

use self::bridge::{
    ControlDisposition, SESSION_CONTROL_PATH, SESSION_CONTROL_SIG_HEADER, SESSION_STATUS_PATH,
    SessionControlCommand, SessionControlReply,
};
use self::capability::{SessionCapability, SessionSigner};
use self::crdt::{CrdtDriver, LoroWireDriver};
use self::frame::{MAX_OPS_PER_SECOND, SessionAddress, SessionFrame};
use self::presence::PresenceMap;

/// The session actor's name in the Rivet actor registry.
pub const SESSION_ACTOR: &str = "session";
/// Maximum control request body accepted on `/_session/control`.
const MAX_CONTROL_BODY: usize = 64 * 1024;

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

pub(super) struct Peer {
    pub(super) id: u64,
    pub(super) label: String,
    pub(super) ws: WebSocket,
    pub(super) first_frame_seen: bool,
    pub(super) capability: Option<SessionCapability>,
    pub(super) bridge_authorization: Option<String>,
    pub(super) rate: RateBucket,
}

pub(super) struct SessionState {
    pub(super) address: Option<SessionAddress>,
    pub(super) locked: bool,
    pub(super) seq: u64,
    pub(super) uncompacted_ops: u32,
    pub(super) checkpoint_rev: u64,
    pub(super) checkpoint_digest: String,
    pub(super) driver: Box<dyn CrdtDriver>,
    pub(super) presence: PresenceMap,
    pub(super) revocations: BTreeMap<String, (String, u64, u64)>,
    pub(super) peers: BTreeMap<u64, Peer>,
}

impl Default for SessionState {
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

/// Universal governed realtime Rivet actor (`session/{kind}/{orgId}/{envId}/{resourceKey}`).
pub struct SessionActor {
    pub(super) config: Arc<HostConfig>,
    pub(super) telemetry: Arc<dyn TelemetrySink>,
    pub(super) state: Mutex<SessionState>,
    pub(super) control_lock: Mutex<()>,
    pub(super) checkpoint_lock: Mutex<()>,
    pub(super) next_peer: AtomicU64,
}

impl std::fmt::Debug for SessionActor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionActor")
            .field("telemetry", &self.telemetry.sink_name())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Actor for SessionActor {
    type Input = ();
    type Actions = ();
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = true;

    async fn create(_ctx: &Ctx<Self>) -> Result<Self> {
        let config = crate::config::get();
        let http = crate::egress::outbound_client()?;
        let telemetry = build_sink(&config.telemetry, &http, config.conformance);
        Ok(Self {
            config,
            telemetry,
            state: Mutex::new(SessionState::default()),
            control_lock: Mutex::new(()),
            checkpoint_lock: Mutex::new(()),
            next_peer: AtomicU64::new(1),
        })
    }

    async fn on_start(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        self.ensure_hydrated(&ctx).await?;
        Ok(())
    }

    async fn on_sleep(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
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
            match store::compact_crdt_snapshot(ctx.sql(), &snapshot, seq).await {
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
        Ok(())
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        req: Request,
    ) -> Result<ActorHttpResponse> {
        Ok(self.handle_http(&ctx, req).await.into())
    }

    async fn on_websocket(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        ws: WebSocket,
        _req: Request,
    ) -> Result<()> {
        self.accept_socket(ctx, &ws).await;
        Ok(())
    }
}

fn actor_key_string(ctx: &Ctx<SessionActor>) -> String {
    match ctx.key().as_slice() {
        [rivetkit::ActorKeySegment::String(key)] => key.clone(),
        _ => String::new(),
    }
}

pub(super) fn send_frame(ws: &WebSocket, frame: &SessionFrame) {
    if let Ok(text) = frame.to_wire_text() {
        ws.send(WsMessage::Text(text));
    }
}

impl SessionActor {
    /// Ensure durable state from actor-local SQLite is hydrated once per wake cycle.
    pub(super) async fn ensure_hydrated(&self, ctx: &Ctx<Self>) -> Result<SessionAddress> {
        {
            let state = self.state.lock().await;
            if let Some(address) = &state.address {
                return Ok(address.clone());
            }
        }
        let raw_key = actor_key_string(ctx);
        let address = SessionAddress::parse_actor_key(&raw_key).map_err(anyhow::Error::msg)?;
        store::ensure_schema(ctx.sql(), &address.actor_key()).await?;
        let loaded = store::hydrate(ctx.sql(), now_ms()).await?;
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

    async fn handle_http(self: &Arc<Self>, ctx: &Ctx<Self>, req: Request) -> Response {
        let address = match self.ensure_hydrated(ctx).await {
            Ok(address) => address,
            Err(error) => {
                return refusal(
                    400,
                    "session.invalid_address",
                    "invalid",
                    "invalid session actor address",
                    &format!("{error:#}"),
                    false,
                );
            }
        };
        let path = req.uri().path();
        if path == SESSION_STATUS_PATH && *req.method() == http::Method::GET {
            let state = self.state.lock().await;
            return json_response(
                200,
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
        if path == SESSION_CONTROL_PATH && *req.method() == http::Method::POST {
            return self.handle_control(ctx, &address, &req).await;
        }
        refusal(
            404,
            "route.not_found",
            "not_found",
            "session route not found",
            "connect with WebSocket norn.session.v1 or POST /_session/control",
            false,
        )
    }

    async fn handle_control(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        req: &Request,
    ) -> Response {
        let now = now_ms();
        let command = match self.parse_control_request(address, req, now) {
            Ok(command) => command,
            Err(response) => return *response,
        };
        let _control_guard = self.control_lock.lock().await;
        let idem_key = command.idempotency_key().to_owned();
        let kind_label = command.kind_label();
        let seen = match store::has_outbound_command(ctx.sql(), &idem_key).await {
            Ok(seen) => seen,
            Err(error) => {
                return refusal(
                    503,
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
            return json_response(
                200,
                serde_json::to_string(&SessionControlReply {
                    disposition: ControlDisposition::Deduplicated,
                    kicked_peers: 0,
                    locked,
                })
                .unwrap_or_default(),
            );
        }
        let reply = match self.apply_control_command(ctx, address, command, now).await {
            Ok(reply) => reply,
            Err(response) => return *response,
        };
        if let Err(error) =
            store::record_outbound_command(ctx.sql(), &idem_key, kind_label, now).await
        {
            tracing::warn!(
                error = %format!("{error:#}"),
                "failed to persist outbound control idempotency key after apply"
            );
        }
        json_response(200, serde_json::to_string(&reply).unwrap_or_default())
    }

    fn parse_control_request(
        &self,
        address: &SessionAddress,
        req: &Request,
        now: u64,
    ) -> Result<SessionControlCommand, Box<Response>> {
        if req.body().len() > MAX_CONTROL_BODY {
            return Err(Box::new(refusal(
                413,
                "request.too_large",
                "limit",
                "control body too large",
                "keep session control commands within 64 KiB",
                false,
            )));
        }
        let signer = SessionSigner::from_config(&self.config).map_err(|denied| {
            Box::new(refusal(
                503,
                denied.code(),
                "host",
                denied.message(),
                "configure NORN_SESSION_KEY",
                false,
            ))
        })?;
        let sig = req
            .headers()
            .get(SESSION_CONTROL_SIG_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if let Err(denied) = signer.verify_control(sig, &address.actor_key(), req.body(), now) {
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
            return Err(Box::new(refusal(
                403,
                denied.code(),
                "permission",
                denied.message(),
                "control envelope signature required",
                false,
            )));
        }
        serde_json::from_slice::<SessionControlCommand>(req.body()).map_err(|_err| {
            Box::new(refusal(
                400,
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
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        command: SessionControlCommand,
        now: u64,
    ) -> Result<SessionControlReply, Box<Response>> {
        let reply = match command {
            SessionControlCommand::SessionKick {
                principal,
                reason,
                ttl_ms,
                ..
            } => {
                let kicked = self
                    .revoke_principal(ctx, address, &principal, &reason, ttl_ms, now)
                    .await
                    .map_err(|error| {
                        Box::new(refusal(
                            503,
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
                if let Err(error) = store::set_locked(ctx.sql(), locked).await {
                    return Err(Box::new(refusal(
                        503,
                        "host.unavailable",
                        "host",
                        "could not persist lock state",
                        &format!("{error:#}"),
                        true,
                    )));
                }
                let sockets: Vec<WebSocket> = {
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
                self.apply_connector_send(ctx, address, idempotency_key, channel, payload, now)
                    .await?
            }
        };
        Ok(reply)
    }

    async fn apply_connector_send(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        idempotency_key: String,
        channel: String,
        payload: serde_json::Value,
        now: u64,
    ) -> Result<SessionControlReply, Box<Response>> {
        let encoded = json!({ "channel": channel, "payload": payload }).to_string();
        let payload_bytes = encoded.as_bytes();
        let candidate_seq = self.state.lock().await.seq.saturating_add(1);
        if let Err(error) = store::advance_seq(ctx.sql(), candidate_seq).await {
            return Err(Box::new(refusal(
                503,
                "host.unavailable",
                "host",
                "could not persist connector sequence",
                &format!("{error:#}"),
                true,
            )));
        }
        let (seq, sockets, locked): (u64, Vec<WebSocket>, bool) = {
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

    pub(super) async fn revoke_principal(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        principal: &str,
        reason: &str,
        ttl_ms: u64,
        now: u64,
    ) -> Result<u32> {
        let clamped_ttl = ttl_ms.clamp(60_000, capability::MAX_CAPABILITY_LIFETIME_MS);
        let expires_at = now.saturating_add(clamped_ttl);
        store::record_revocation(ctx.sql(), principal, reason, now, expires_at).await?;
        let to_kick: Vec<(u64, WebSocket)> = {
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
