//! WebSocket lifecycle, capability auth, sync, ephemeral presence, and admin revoke
//! handlers for [`SessionActor`].

use std::sync::Arc;
use std::sync::atomic::Ordering;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rivetkit::{Ctx, WebSocket, WsMessage};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::actor::now_ms;
use crate::telemetry::{TelemetryEvent, TelemetryEventKind};

use super::capability::{CapabilityDenied, SessionCapability, SessionSigner};
use super::frame::{
    MAX_PEERS_PER_SESSION, MAX_QUEUED_SESSION_FRAMES, MAX_SESSION_FRAME_BYTES, PresenceCursor,
    SESSION_HELLO, SessionAddress, SessionFrame, SessionKind,
};
use super::{Peer, RateBucket, SessionActor, send_frame, store};

/// Maximum router `SESSION_HELLO` bootstrap frame size.
const MAX_SESSION_HELLO_BYTES: usize = 16 * 1024;

impl SessionActor {
    pub(super) async fn accept_socket(self: Arc<Self>, ctx: Ctx<Self>, ws: &WebSocket) {
        let address = match self.ensure_hydrated(&ctx).await {
            Ok(address) => address,
            Err(_error) => {
                ws.close(Some(1011), Some("session unavailable".to_owned()))
                    .await;
                return;
            }
        };
        let id = self.next_peer.fetch_add(1, Ordering::AcqRel);
        let peer_id = format!("p{id}");
        let admitted = {
            let mut state = self.state.lock().await;
            if state.peers.len() >= MAX_PEERS_PER_SESSION {
                false
            } else {
                state.peers.insert(
                    id,
                    Peer {
                        id,
                        label: peer_id,
                        ws: ws.clone(),
                        first_frame_seen: false,
                        capability: None,
                        bridge_authorization: None,
                        rate: RateBucket {
                            window_start_ms: now_ms(),
                            used: 0,
                        },
                    },
                );
                true
            }
        };
        if !admitted {
            ws.close(Some(1013), Some("too many session peers".to_owned()))
                .await;
            return;
        }
        let (tx, mut rx) = mpsc::channel::<WsMessage>(MAX_QUEUED_SESSION_FRAMES);
        let ws_overflow = ws.clone();
        ws.configure_message_event_callback(Some(Arc::new(move |message, _index| {
            if let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(message) {
                let ws_close = ws_overflow.clone();
                tokio::spawn(async move {
                    ws_close
                        .close(Some(1008), Some("session peer overwhelmed".to_owned()))
                        .await;
                });
            }
            Ok(())
        })));
        let actor_close = Arc::downgrade(&self);
        let close_addr = address.clone();
        ws.configure_close_event_callback(Some(Arc::new(move |_code, _reason, _clean| {
            let actor = actor_close.upgrade();
            let addr = close_addr.clone();
            Box::pin(async move {
                if let Some(actor) = actor {
                    actor.disconnect_peer(id, &addr).await;
                }
                Ok::<(), anyhow::Error>(())
            })
        })));
        let ws_loop = ws.clone();
        tokio::spawn(async move {
            while let Some(message) = rx.recv().await {
                if !self
                    .handle_ws_message(&ctx, &address, id, &ws_loop, message)
                    .await
                {
                    break;
                }
            }
            self.disconnect_peer(id, &address).await;
        });
    }

    async fn disconnect_peer(&self, id: u64, address: &SessionAddress) {
        let removed = {
            let mut state = self.state.lock().await;
            let peer = state.peers.remove(&id);
            if let Some(peer) = &peer {
                state.presence.remove_peer(&peer.label);
            }
            let remaining = u32::try_from(state.peers.len()).unwrap_or(u32::MAX);
            peer.map(|p| (p, remaining))
        };
        if let Some((peer, remaining)) = removed {
            let mut event = TelemetryEvent::structural(
                TelemetryEventKind::SessionDisconnected,
                now_ms(),
                &address.scope_key(),
                address.kind.as_str(),
                &address.resource_key,
            )
            .with_metrics(0, 0, remaining);
            if let Some(cap) = &peer.capability {
                event = event
                    .with_principal(&cap.principal)
                    .with_mode(cap.mode.as_str());
            }
            self.telemetry.emit(event);
        }
    }

    async fn handle_ws_message(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        id: u64,
        ws: &WebSocket,
        message: WsMessage,
    ) -> bool {
        let WsMessage::Text(raw) = message else {
            ws.close(Some(1003), Some("text frames only".to_owned()))
                .await;
            return false;
        };
        let is_first_frame = {
            let mut state = self.state.lock().await;
            let Some(peer) = state.peers.get_mut(&id) else {
                return false;
            };
            let first = !peer.first_frame_seen;
            peer.first_frame_seen = true;
            first
        };
        if is_first_frame
            && raw.len() <= MAX_SESSION_HELLO_BYTES
            && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
            && parsed.get("type").and_then(Value::as_str) == Some(SESSION_HELLO)
        {
            if let Some(auth) = parsed.get("authorization").and_then(Value::as_str) {
                let mut state = self.state.lock().await;
                if let Some(peer) = state.peers.get_mut(&id) {
                    peer.bridge_authorization = Some(auth.to_owned());
                }
            }
            return true;
        }
        if raw.len() > MAX_SESSION_FRAME_BYTES {
            ws.close(Some(1009), Some("session frame too large".to_owned()))
                .await;
            return false;
        }
        let frame = match SessionFrame::from_wire_text(&raw) {
            Ok(frame) => frame,
            Err((code, msg)) => {
                send_frame(ws, &SessionFrame::error(code, msg, false));
                return true;
            }
        };
        match frame {
            SessionFrame::Auth { capability } => {
                self.handle_auth(address, id, ws, &capability).await
            }
            SessionFrame::Sync {
                state_vector_b64,
                seq,
                ..
            } => {
                self.handle_sync(ctx, address, id, ws, &state_vector_b64, seq)
                    .await
            }
            SessionFrame::Op {
                op_id, payload_b64, ..
            } => {
                self.handle_op(ctx, address, id, ws, &op_id, &payload_b64)
                    .await
            }
            SessionFrame::Presence {
                cursor,
                typing,
                state,
                ttl_ms,
                ..
            } => {
                self.handle_presence(address, id, ws, cursor, typing, state, ttl_ms)
                    .await
            }
            SessionFrame::Checkpoint {
                action_id,
                idempotency_key,
                ..
            } => {
                self.handle_checkpoint(ctx, address, id, ws, &action_id, &idempotency_key)
                    .await
            }
            SessionFrame::Revoke {
                principal, reason, ..
            } => {
                self.handle_peer_revoke(ctx, address, id, ws, &principal, &reason)
                    .await
            }
            SessionFrame::Ack { .. } | SessionFrame::Error { .. } => true,
        }
    }

    async fn handle_auth(
        &self,
        address: &SessionAddress,
        id: u64,
        ws: &WebSocket,
        token: &str,
    ) -> bool {
        let now = now_ms();
        let signer = match SessionSigner::from_config(&self.config) {
            Ok(signer) => signer,
            Err(denied) => {
                send_frame(
                    ws,
                    &SessionFrame::error(denied.code(), denied.message(), false),
                );
                ws.close(Some(1011), Some("session key unavailable".to_owned()))
                    .await;
                return false;
            }
        };
        let verified = match signer.verify(token, address, now) {
            Ok(claims) => claims,
            Err(denied) => {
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
                send_frame(
                    ws,
                    &SessionFrame::error(denied.code(), denied.message(), false),
                );
                ws.close(Some(4401), Some("capability denied".to_owned()))
                    .await;
                return false;
            }
        };
        let (peer_count, seq, initial_presence, revoked_reason) = {
            let mut state = self.state.lock().await;
            if let Some((reason, _, exp)) = state.revocations.get(&verified.principal)
                && *exp > now
            {
                (0_u32, state.seq, Vec::new(), Some(reason.clone()))
            } else {
                if let Some(peer) = state.peers.get_mut(&id) {
                    peer.capability = Some(verified.clone());
                }
                let count = u32::try_from(state.peers.len()).unwrap_or(u32::MAX);
                let pres = state.presence.snapshot_frames(now);
                (count, state.seq, pres, None)
            }
        };
        if let Some(reason) = revoked_reason {
            send_frame(
                ws,
                &SessionFrame::Revoke {
                    principal: verified.principal.clone(),
                    reason,
                    revoked_at_ms: now,
                },
            );
            ws.close(Some(4403), Some("session revoked".to_owned()))
                .await;
            return false;
        }
        send_frame(
            ws,
            &SessionFrame::Ack {
                ref_id: "auth".to_owned(),
                seq,
                accepted: true,
            },
        );
        for pres_frame in initial_presence {
            send_frame(ws, &pres_frame);
        }
        let ws_expire = ws.clone();
        let remaining_ms = verified.exp_ms.saturating_sub(now);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(remaining_ms)).await;
            ws_expire
                .close(Some(4401), Some("session capability expired".to_owned()))
                .await;
        });
        self.telemetry.emit(
            TelemetryEvent::structural(
                TelemetryEventKind::SessionConnected,
                now,
                &address.scope_key(),
                address.kind.as_str(),
                &address.resource_key,
            )
            .with_principal(&verified.principal)
            .with_mode(verified.mode.as_str())
            .with_metrics(0, 0, peer_count),
        );
        true
    }

    pub(super) async fn require_authenticated(
        &self,
        id: u64,
        ws: &WebSocket,
    ) -> Option<(SessionCapability, String, Option<String>)> {
        let now = now_ms();
        let info = {
            let state = self.state.lock().await;
            let peer = state.peers.get(&id)?;
            let cap = peer.capability.clone()?;
            let revoked = state
                .revocations
                .get(&cap.principal)
                .is_some_and(|(_, _, exp)| *exp > now);
            Some((
                cap,
                peer.label.clone(),
                peer.bridge_authorization.clone(),
                revoked,
            ))
        };
        match info {
            Some((cap, peer_id, auth, false)) if cap.exp_ms > now => Some((cap, peer_id, auth)),
            Some((_, _, _, true)) => {
                send_frame(
                    ws,
                    &SessionFrame::error(
                        CapabilityDenied::Revoked.code(),
                        CapabilityDenied::Revoked.message(),
                        false,
                    ),
                );
                ws.close(Some(4403), Some("session revoked".to_owned()))
                    .await;
                None
            }
            _ => {
                send_frame(
                    ws,
                    &SessionFrame::error("session.unauthenticated", "send auth frame first", false),
                );
                None
            }
        }
    }

    async fn handle_sync(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        id: u64,
        ws: &WebSocket,
        state_vector_b64: &str,
        since_seq: u64,
    ) -> bool {
        if self.require_authenticated(id, ws).await.is_none() {
            return true;
        }
        if address.kind == SessionKind::Stream {
            let entries = match store::stream_since(ctx.sql(), since_seq).await {
                Ok(entries) => entries,
                Err(_error) => {
                    send_frame(
                        ws,
                        &SessionFrame::error(
                            "session.storage_error",
                            "could not read stream",
                            true,
                        ),
                    );
                    return true;
                }
            };
            for entry in entries {
                send_frame(
                    ws,
                    &SessionFrame::Op {
                        op_id: entry.event_id,
                        payload_b64: URL_SAFE_NO_PAD.encode(&entry.payload),
                        seq: entry.seq,
                    },
                );
            }
            let current_seq = self.state.lock().await.seq;
            send_frame(
                ws,
                &SessionFrame::Sync {
                    state_vector_b64: String::new(),
                    update_b64: None,
                    seq: current_seq,
                },
            );
            return true;
        }
        let remote_sv = if state_vector_b64.is_empty() {
            Vec::new()
        } else if let Ok(bytes) = URL_SAFE_NO_PAD.decode(state_vector_b64) {
            bytes
        } else {
            send_frame(
                ws,
                &SessionFrame::error(
                    "crdt.invalid_state_vector",
                    "invalid base64url state vector",
                    false,
                ),
            );
            return true;
        };
        let reply = {
            let state = self.state.lock().await;
            let sv = URL_SAFE_NO_PAD.encode(state.driver.encode_state_vector());
            let diff = if remote_sv.is_empty() {
                state.driver.export_snapshot()
            } else {
                state.driver.diff_since(&remote_sv)
            };
            diff.map(|bytes| SessionFrame::Sync {
                state_vector_b64: sv,
                update_b64: Some(URL_SAFE_NO_PAD.encode(bytes)),
                seq: state.seq,
            })
        };
        match reply {
            Ok(frame) => send_frame(ws, &frame),
            Err(error) => {
                send_frame(
                    ws,
                    &SessionFrame::error("crdt.sync_failed", error.to_string(), false),
                );
            }
        }
        true
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "presence update carries cursor, typing flag, bounded state and TTL"
    )]
    async fn handle_presence(
        &self,
        address: &SessionAddress,
        id: u64,
        ws: &WebSocket,
        cursor: Option<PresenceCursor>,
        typing: bool,
        presence_state: Option<Value>,
        ttl_ms: u32,
    ) -> bool {
        let Some((cap, peer_id, _auth)) = self.require_authenticated(id, ws).await else {
            return true;
        };
        let now = now_ms();
        let update = {
            let mut state = self.state.lock().await;
            let result = state.presence.upsert(
                peer_id,
                cap.principal.clone(),
                cursor,
                typing,
                presence_state,
                (ttl_ms, now),
            );
            match result {
                Ok((entry, new_peak)) => {
                    let targets: Vec<WebSocket> = state
                        .peers
                        .values()
                        .filter(|peer| {
                            peer.id != id
                                && peer.capability.as_ref().is_some_and(|cap| cap.exp_ms > now)
                        })
                        .map(|peer| peer.ws.clone())
                        .collect();
                    Ok((entry.to_frame(now), new_peak, targets))
                }
                Err(code) => Err(code),
            }
        };
        match update {
            Ok((frame, new_peak, targets)) => {
                for target in targets {
                    send_frame(&target, &frame);
                }
                if let Some(peak) = new_peak {
                    self.telemetry.emit(
                        TelemetryEvent::structural(
                            TelemetryEventKind::PresencePeak,
                            now,
                            &address.scope_key(),
                            address.kind.as_str(),
                            &address.resource_key,
                        )
                        .with_metrics(0, 0, peak),
                    );
                }
            }
            Err(code) => {
                send_frame(
                    ws,
                    &SessionFrame::error(code, "presence limit reached", true),
                );
            }
        }
        true
    }

    async fn handle_peer_revoke(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        id: u64,
        ws: &WebSocket,
        principal: &str,
        reason: &str,
    ) -> bool {
        let Some((cap, _peer_id, _auth)) = self.require_authenticated(id, ws).await else {
            return true;
        };
        if !cap.mode.is_admin() {
            send_frame(
                ws,
                &SessionFrame::error(
                    "authz.admin_required",
                    "admin capability required to revoke",
                    false,
                ),
            );
            return true;
        }
        let kicked = match self
            .revoke_principal(
                ctx,
                address,
                principal,
                reason,
                super::capability::DEFAULT_CAPABILITY_LIFETIME_MS,
                now_ms(),
            )
            .await
        {
            Ok(kicked) => kicked,
            Err(_error) => {
                send_frame(
                    ws,
                    &SessionFrame::error(
                        "session.storage_error",
                        "failed to persist session revocation",
                        true,
                    ),
                );
                return true;
            }
        };
        let seq = self.state.lock().await.seq;
        send_frame(
            ws,
            &SessionFrame::Ack {
                ref_id: format!("revoke:{principal}:{kicked}"),
                seq,
                accepted: true,
            },
        );
        true
    }
}
