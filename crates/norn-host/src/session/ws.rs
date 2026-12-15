//! Portable WebSocket peer lifecycle, capability auth, sync, presence, and
//! admin revoke handlers for [`SessionEngine`].

use std::sync::atomic::Ordering;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;

use crate::runtime::{ActorDispatcher, ActorSql, WsFrame, WsTransport};
use crate::telemetry::{TelemetryEvent, TelemetryEventKind};

use super::capability::{CapabilityDenied, SessionCapability};
use super::frame::{
    MAX_PEERS_PER_SESSION, MAX_SESSION_FRAME_BYTES, PresenceCursor, SESSION_HELLO, SessionAddress,
    SessionFrame, SessionKind,
};
use super::{Peer, RateBucket, SessionEngine, send_frame, store};

/// Maximum router `SESSION_HELLO` bootstrap frame size.
const MAX_SESSION_HELLO_BYTES: usize = 16 * 1024;

impl<W: WsTransport> SessionEngine<W> {
    /// Admit a newly accepted WebSocket peer, returning its `(address, peer_id)`
    /// or `None` after closing the socket on error/capacity overflow.
    pub async fn register_peer(
        &self,
        sql: &dyn ActorSql,
        raw_key: &str,
        ws: &W,
    ) -> Option<(SessionAddress, u64)> {
        let address = match self.ensure_hydrated(sql, raw_key).await {
            Ok(address) => address,
            Err(_error) => {
                ws.close(Some(1011), Some("session unavailable".to_owned()))
                    .await;
                return None;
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
                            window_start_ms: self.now_ms(),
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
            return None;
        }
        Some((address, id))
    }

    /// Cleanly remove a disconnected peer and clear its ephemeral presence.
    pub async fn disconnect_peer(&self, id: u64, address: &SessionAddress) {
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
                self.now_ms(),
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

    /// Handle one inbound WebSocket frame for peer `id`; returns `false` when
    /// the socket was closed and its loop should stop.
    pub async fn handle_ws_frame(
        &self,
        sql: &dyn ActorSql,
        dispatcher: Option<&dyn ActorDispatcher>,
        address: &SessionAddress,
        id: u64,
        ws: &W,
        frame: WsFrame,
    ) -> bool {
        let WsFrame::Text(raw) = frame else {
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
        let parsed = match SessionFrame::from_wire_text(&raw) {
            Ok(parsed) => parsed,
            Err((code, msg)) => {
                send_frame(ws, &SessionFrame::error(code, msg, false));
                return true;
            }
        };
        match parsed {
            SessionFrame::Auth { capability } => {
                self.handle_auth(address, id, ws, &capability).await
            }
            SessionFrame::Sync {
                state_vector_b64,
                seq,
                ..
            } => {
                self.handle_sync(sql, address, id, ws, &state_vector_b64, seq)
                    .await
            }
            SessionFrame::Op {
                op_id, payload_b64, ..
            } => {
                self.handle_op(sql, dispatcher, address, id, ws, &op_id, &payload_b64)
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
                self.handle_checkpoint(
                    sql,
                    dispatcher,
                    address,
                    id,
                    ws,
                    &action_id,
                    &idempotency_key,
                )
                .await
            }
            SessionFrame::Revoke {
                principal, reason, ..
            } => {
                self.handle_peer_revoke(sql, address, id, ws, &principal, &reason)
                    .await
            }
            SessionFrame::Ack { .. } | SessionFrame::Error { .. } => true,
        }
    }

    async fn handle_auth(&self, address: &SessionAddress, id: u64, ws: &W, token: &str) -> bool {
        let now = self.now_ms();
        let signer = match self.signer() {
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
        ws: &W,
    ) -> Option<(SessionCapability, String, Option<String>)> {
        let now = self.now_ms();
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
        sql: &dyn ActorSql,
        address: &SessionAddress,
        id: u64,
        ws: &W,
        state_vector_b64: &str,
        since_seq: u64,
    ) -> bool {
        if self.require_authenticated(id, ws).await.is_none() {
            return true;
        }
        if address.kind == SessionKind::Stream {
            let entries = match store::stream_since(sql, since_seq).await {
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
        ws: &W,
        cursor: Option<PresenceCursor>,
        typing: bool,
        presence_state: Option<Value>,
        ttl_ms: u32,
    ) -> bool {
        let Some((cap, peer_id, _auth)) = self.require_authenticated(id, ws).await else {
            return true;
        };
        let now = self.now_ms();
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
                    let targets: Vec<W> = state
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
        sql: &dyn ActorSql,
        address: &SessionAddress,
        id: u64,
        ws: &W,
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
                sql,
                address,
                principal,
                reason,
                super::capability::DEFAULT_CAPABILITY_LIFETIME_MS,
                self.now_ms(),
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
