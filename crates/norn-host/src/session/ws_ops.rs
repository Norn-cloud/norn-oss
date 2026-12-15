//! Mutation, CRDT, stream, connector, and semantic checkpoint handlers for
//! [`SessionEngine`].

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use crate::runtime::{ActorDispatcher, ActorSql, WsTransport};
use crate::telemetry::{TelemetryEvent, TelemetryEventKind};

use super::bridge::{CellActionOutcome, DEFAULT_CONNECTOR_RECEIVE_ACTION, dispatch_cell_action};
use super::capability::SessionCapability;
use super::frame::{
    MAX_OP_PAYLOAD_BYTES, MAX_UNCOMPACTED_OPS, SessionAddress, SessionFrame, SessionKind,
};
use super::{SessionEngine, send_frame, store};

struct PreparedCheckpoint<W: WsTransport> {
    projected: Value,
    digest: String,
    next_rev: u64,
    seq: u64,
    ops_before: u32,
    snapshot: Vec<u8>,
    peers: Vec<W>,
}

impl<W: WsTransport> SessionEngine<W> {
    #[allow(
        clippy::too_many_arguments,
        reason = "op dispatch binds storage, optional bridge, address, sender id, socket, op id and payload"
    )]
    pub(super) async fn handle_op(
        &self,
        sql: &dyn ActorSql,
        dispatcher: Option<&dyn ActorDispatcher>,
        address: &SessionAddress,
        id: u64,
        ws: &W,
        op_id: &str,
        payload_b64: &str,
    ) -> bool {
        let Some((cap, _peer_id, bridge_auth)) = self.require_authenticated(id, ws).await else {
            return true;
        };
        if !cap.mode.can_write() {
            send_frame(
                ws,
                &SessionFrame::error("authz.read_only", "write mode required for op", false),
            );
            return true;
        }
        let now = self.now_ms();
        let Ok(payload) = URL_SAFE_NO_PAD.decode(payload_b64) else {
            send_frame(
                ws,
                &SessionFrame::error(
                    "session.invalid_payload",
                    "payload_b64 must be base64url",
                    false,
                ),
            );
            return true;
        };
        if payload.len() > MAX_OP_PAYLOAD_BYTES {
            send_frame(
                ws,
                &SessionFrame::error(
                    "session.payload_too_large",
                    "op payload exceeds limit",
                    false,
                ),
            );
            return true;
        }
        let (locked, allowed) = {
            let mut state = self.state.lock().await;
            let allowed = state
                .peers
                .get_mut(&id)
                .is_some_and(|peer| peer.rate.allow(now));
            (state.locked, allowed)
        };
        if locked {
            send_frame(
                ws,
                &SessionFrame::error("session.locked", "session is locked for writes", false),
            );
            return true;
        }
        if !allowed {
            send_frame(
                ws,
                &SessionFrame::error("session.rate_limited", "op rate limit exceeded", true),
            );
            return true;
        }
        match address.kind {
            SessionKind::Crdt => {
                self.apply_crdt_op(sql, id, ws, op_id, payload_b64, &payload, now)
                    .await;
            }
            SessionKind::Stream => {
                self.apply_stream_op(sql, id, ws, op_id, payload_b64, &payload, now)
                    .await;
            }
            SessionKind::Connector => {
                self.apply_connector_op(
                    sql,
                    dispatcher,
                    address,
                    ws,
                    op_id,
                    &payload,
                    &cap,
                    bridge_auth.as_deref(),
                    now,
                )
                .await;
            }
            SessionKind::Presence => {
                send_frame(
                    ws,
                    &SessionFrame::error(
                        "session.invalid_op",
                        "presence sessions accept presence frames only",
                        false,
                    ),
                );
            }
        }
        true
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "CRDT op application binds storage, sender, socket, op identity, encoded and raw payload, and clock"
    )]
    async fn apply_crdt_op(
        &self,
        sql: &dyn ActorSql,
        sender_id: u64,
        ws: &W,
        op_id: &str,
        payload_b64: &str,
        payload: &[u8],
        now: u64,
    ) {
        let candidate_seq = {
            let state = self.state.lock().await;
            if let Err(error) = state.driver.validate_update(payload) {
                send_frame(
                    ws,
                    &SessionFrame::error("crdt.apply_failed", error.to_string(), false),
                );
                return;
            }
            state.seq.saturating_add(1)
        };
        let fresh = match store::append_crdt_op(sql, candidate_seq, op_id, payload, now).await {
            Ok(fresh) => fresh,
            Err(_error) => {
                send_frame(
                    ws,
                    &SessionFrame::error(
                        "session.storage_error",
                        "failed to persist CRDT op",
                        true,
                    ),
                );
                return;
            }
        };
        if !fresh {
            let current_seq = self.state.lock().await.seq;
            send_frame(
                ws,
                &SessionFrame::Ack {
                    ref_id: op_id.to_owned(),
                    seq: current_seq,
                    accepted: true,
                },
            );
            return;
        }
        self.commit_crdt_op(
            sql,
            ws,
            (sender_id, candidate_seq, now),
            (op_id, payload_b64, payload),
        )
        .await;
    }

    async fn commit_crdt_op(
        &self,
        sql: &dyn ActorSql,
        ws: &W,
        meta: (u64, u64, u64),
        op: (&str, &str, &[u8]),
    ) {
        let (sender_id, candidate_seq, now) = meta;
        let (op_id, payload_b64, payload) = op;
        let (seq, compact_plan, fanout) = {
            let mut state = self.state.lock().await;
            if let Err(error) = state.driver.apply_update(payload) {
                send_frame(
                    ws,
                    &SessionFrame::error("crdt.apply_failed", error.to_string(), false),
                );
                return;
            }
            state.seq = state.seq.max(candidate_seq);
            state.uncompacted_ops = state.uncompacted_ops.saturating_add(1);
            let plan = if state.uncompacted_ops >= MAX_UNCOMPACTED_OPS {
                let ops = state.uncompacted_ops;
                state.driver.export_snapshot().ok().map(|snap| (snap, ops))
            } else {
                None
            };
            let targets: Vec<W> = state
                .peers
                .values()
                .filter(|peer| {
                    peer.id != sender_id
                        && peer.capability.as_ref().is_some_and(|cap| cap.exp_ms > now)
                })
                .map(|peer| peer.ws.clone())
                .collect();
            (state.seq, plan, targets)
        };
        if let Some((snapshot, ops)) = compact_plan
            && store::compact_crdt_snapshot(sql, &snapshot, seq)
                .await
                .is_ok()
        {
            let mut state = self.state.lock().await;
            state.uncompacted_ops = state.uncompacted_ops.saturating_sub(ops);
        }
        let broadcast = SessionFrame::Op {
            op_id: op_id.to_owned(),
            payload_b64: payload_b64.to_owned(),
            seq,
        };
        for target in fanout {
            send_frame(&target, &broadcast);
        }
        send_frame(
            ws,
            &SessionFrame::Ack {
                ref_id: op_id.to_owned(),
                seq,
                accepted: true,
            },
        );
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "stream op application binds storage, sender, socket, op identity, encoded and raw payload, and clock"
    )]
    async fn apply_stream_op(
        &self,
        sql: &dyn ActorSql,
        sender_id: u64,
        ws: &W,
        op_id: &str,
        payload_b64: &str,
        payload: &[u8],
        now: u64,
    ) {
        let candidate_seq = self.state.lock().await.seq.saturating_add(1);
        match store::append_stream_entry(sql, candidate_seq, op_id, payload, now).await {
            Ok(true) => {
                let (seq, fanout) = {
                    let mut state = self.state.lock().await;
                    state.seq = state.seq.max(candidate_seq);
                    let targets: Vec<W> = state
                        .peers
                        .values()
                        .filter(|peer| {
                            peer.id != sender_id
                                && peer.capability.as_ref().is_some_and(|cap| cap.exp_ms > now)
                        })
                        .map(|peer| peer.ws.clone())
                        .collect();
                    (state.seq, targets)
                };
                let frame = SessionFrame::Op {
                    op_id: op_id.to_owned(),
                    payload_b64: payload_b64.to_owned(),
                    seq,
                };
                for target in fanout {
                    send_frame(&target, &frame);
                }
                send_frame(
                    ws,
                    &SessionFrame::Ack {
                        ref_id: op_id.to_owned(),
                        seq,
                        accepted: true,
                    },
                );
            }
            Ok(false) => {
                let seq = self.state.lock().await.seq;
                send_frame(
                    ws,
                    &SessionFrame::Ack {
                        ref_id: op_id.to_owned(),
                        seq,
                        accepted: true,
                    },
                );
            }
            Err(_error) => {
                send_frame(
                    ws,
                    &SessionFrame::error(
                        "session.storage_error",
                        "failed to persist stream entry",
                        true,
                    ),
                );
            }
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "connector bridge dispatch binds storage, dispatcher, address, socket, payload, capability, auth and clock"
    )]
    async fn apply_connector_op(
        &self,
        sql: &dyn ActorSql,
        dispatcher: Option<&dyn ActorDispatcher>,
        address: &SessionAddress,
        ws: &W,
        op_id: &str,
        payload: &[u8],
        cap: &SessionCapability,
        bridge_auth: Option<&str>,
        now: u64,
    ) {
        let seen = match store::has_connector_dedupe(sql, op_id).await {
            Ok(seen) => seen,
            Err(_error) => {
                send_frame(
                    ws,
                    &SessionFrame::error("session.storage_error", "connector dedupe failed", true),
                );
                return;
            }
        };
        if seen {
            let seq = self.state.lock().await.seq;
            send_frame(
                ws,
                &SessionFrame::Ack {
                    ref_id: op_id.to_owned(),
                    seq,
                    accepted: true,
                },
            );
            return;
        }
        let parsed_event: Value = serde_json::from_slice(payload)
            .unwrap_or_else(|_| json!({ "rawB64": URL_SAFE_NO_PAD.encode(payload) }));
        let action_input = json!({
            "resourceKey": address.resource_key,
            "sessionKind": address.kind.as_str(),
            "eventId": op_id,
            "event": parsed_event,
        });
        let started = self.now_ms();
        let outcome = match dispatcher {
            Some(dispatcher) => {
                dispatch_cell_action(
                    dispatcher,
                    address,
                    DEFAULT_CONNECTOR_RECEIVE_ACTION,
                    op_id,
                    bridge_auth,
                    action_input,
                )
                .await
            }
            None => Err(anyhow::anyhow!("actor dispatcher unavailable")),
        };
        let latency = self.now_ms().saturating_sub(started);
        let bytes = u64::try_from(payload.len()).unwrap_or(u64::MAX);
        self.telemetry.emit(
            TelemetryEvent::structural(
                TelemetryEventKind::ConnectorEvent,
                self.now_ms(),
                &address.scope_key(),
                address.kind.as_str(),
                &address.resource_key,
            )
            .with_principal(&cap.principal)
            .with_metrics(bytes, latency, 0),
        );
        self.finish_connector_op(
            sql,
            address,
            ws,
            &cap.principal,
            (op_id, now, bytes, latency),
            outcome,
        )
        .await;
    }

    async fn finish_connector_op(
        &self,
        sql: &dyn ActorSql,
        address: &SessionAddress,
        ws: &W,
        principal: &str,
        meta: (&str, u64, u64, u64),
        outcome: anyhow::Result<CellActionOutcome>,
    ) {
        let (op_id, now, bytes, latency) = meta;
        match outcome {
            Ok(answer) if answer.committed() => {
                if let Err(error) = store::record_connector_dedupe(sql, op_id, now).await {
                    tracing::warn!(
                        error = %format!("{error:#}"),
                        "failed to persist connector dedupe key after CellActor commit"
                    );
                }
                let seq = {
                    let mut state = self.state.lock().await;
                    state.seq = state.seq.saturating_add(1);
                    state.seq
                };
                let _advanced = store::advance_seq(sql, seq).await;
                self.telemetry.emit(
                    TelemetryEvent::structural(
                        TelemetryEventKind::ActionCommitted,
                        self.now_ms(),
                        &address.scope_key(),
                        address.kind.as_str(),
                        &address.resource_key,
                    )
                    .with_principal(principal)
                    .with_metrics(bytes, latency, 0),
                );
                send_frame(
                    ws,
                    &SessionFrame::Ack {
                        ref_id: op_id.to_owned(),
                        seq,
                        accepted: true,
                    },
                );
            }
            Ok(answer) => {
                let code = answer.refusal_code.as_deref().unwrap_or("action.refused");
                self.telemetry.emit(
                    TelemetryEvent::structural(
                        TelemetryEventKind::ActionRefused,
                        self.now_ms(),
                        &address.scope_key(),
                        address.kind.as_str(),
                        &address.resource_key,
                    )
                    .with_principal(principal)
                    .with_refusal_code(code)
                    .with_metrics(bytes, latency, 0),
                );
                send_frame(
                    ws,
                    &SessionFrame::error(code, "CellActor refused connector event", false),
                );
            }
            Err(_error) => {
                send_frame(
                    ws,
                    &SessionFrame::error(
                        "session.cell_bridge_unavailable",
                        "CellActor unreachable",
                        true,
                    ),
                );
            }
        }
    }

    async fn prepare_checkpoint(&self, ws: &W, now: u64) -> Option<PreparedCheckpoint<W>> {
        let state = self.state.lock().await;
        if state.locked {
            send_frame(
                ws,
                &SessionFrame::error("session.locked", "session is locked", false),
            );
            return None;
        }
        let snapshot = match state.driver.export_snapshot() {
            Ok(snap) => snap,
            Err(error) => {
                send_frame(
                    ws,
                    &SessionFrame::error("crdt.snapshot_failed", error.to_string(), false),
                );
                return None;
            }
        };
        let peers = state
            .peers
            .values()
            .filter(|peer| peer.capability.as_ref().is_some_and(|cap| cap.exp_ms > now))
            .map(|peer| peer.ws.clone())
            .collect();
        Some(PreparedCheckpoint {
            projected: state.driver.project_canonical_json(),
            digest: state.driver.canonical_digest(),
            next_rev: state.checkpoint_rev.saturating_add(1),
            seq: state.seq,
            ops_before: state.uncompacted_ops,
            snapshot,
            peers,
        })
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "checkpoint binds storage, optional bridge, address, sender id, socket, action id and key"
    )]
    pub(super) async fn handle_checkpoint(
        &self,
        sql: &dyn ActorSql,
        dispatcher: Option<&dyn ActorDispatcher>,
        address: &SessionAddress,
        id: u64,
        ws: &W,
        action_id: &str,
        idempotency_key: &str,
    ) -> bool {
        let Some((cap, _peer_id, bridge_auth)) = self.require_authenticated(id, ws).await else {
            return true;
        };
        if !cap.mode.can_write() {
            send_frame(
                ws,
                &SessionFrame::error(
                    "authz.read_only",
                    "write mode required for checkpoint",
                    false,
                ),
            );
            return true;
        }
        let _checkpoint_guard = self.checkpoint_lock.lock().await;
        let Some(prepared) = self.prepare_checkpoint(ws, self.now_ms()).await else {
            return true;
        };
        let started = self.now_ms();
        let input = json!({
            "resourceKey": address.resource_key,
            "sessionKind": address.kind.as_str(),
            "revision": prepared.next_rev,
            "digest": prepared.digest,
            "state": prepared.projected,
        });
        let bytes = u64::try_from(prepared.snapshot.len()).unwrap_or(u64::MAX);
        let outcome = match dispatcher {
            Some(dispatcher) => {
                dispatch_cell_action(
                    dispatcher,
                    address,
                    action_id,
                    idempotency_key,
                    bridge_auth.as_deref(),
                    input,
                )
                .await
            }
            None => Err(anyhow::anyhow!("actor dispatcher unavailable")),
        };
        let latency = self.now_ms().saturating_sub(started);
        match outcome {
            Ok(answer) if answer.committed() => {
                self.commit_checkpoint_success(
                    sql,
                    address,
                    ws,
                    (&cap.principal, action_id, idempotency_key, prepared.digest),
                    (
                        prepared.next_rev,
                        prepared.seq,
                        bytes,
                        latency,
                        prepared.ops_before,
                    ),
                    (prepared.snapshot, prepared.peers),
                )
                .await;
            }
            Ok(answer) => {
                let code = answer.refusal_code.as_deref().unwrap_or("action.refused");
                self.emit_checkpoint_refusal(address, ws, &cap.principal, code, (bytes, latency));
            }
            Err(_error) => {
                send_frame(
                    ws,
                    &SessionFrame::error(
                        "session.cell_bridge_unavailable",
                        "CellActor unreachable",
                        true,
                    ),
                );
            }
        }
        true
    }

    fn emit_checkpoint_refusal(
        &self,
        address: &SessionAddress,
        ws: &W,
        principal: &str,
        code: &str,
        metrics: (u64, u64),
    ) {
        let (bytes, latency) = metrics;
        self.telemetry.emit(
            TelemetryEvent::structural(
                TelemetryEventKind::ActionRefused,
                self.now_ms(),
                &address.scope_key(),
                address.kind.as_str(),
                &address.resource_key,
            )
            .with_principal(principal)
            .with_refusal_code(code)
            .with_metrics(bytes, latency, 0),
        );
        send_frame(
            ws,
            &SessionFrame::error(code, "CellActor refused checkpoint", false),
        );
    }

    async fn commit_checkpoint_success(
        &self,
        sql: &dyn ActorSql,
        address: &SessionAddress,
        ws: &W,
        ids: (&str, &str, &str, String),
        metrics: (u64, u64, u64, u64, u32),
        delivery: (Vec<u8>, Vec<W>),
    ) {
        let (principal, action_id, idempotency_key, digest) = ids;
        let (next_rev, seq, bytes, latency, ops_before) = metrics;
        let (snapshot, peers) = delivery;
        let _recorded = store::record_checkpoint(sql, next_rev, &digest).await;
        let compacted = store::compact_crdt_snapshot(sql, &snapshot, seq)
            .await
            .is_ok();
        {
            let mut state = self.state.lock().await;
            state.checkpoint_rev = next_rev;
            state.checkpoint_digest.clone_from(&digest);
            if compacted {
                state.uncompacted_ops = state.uncompacted_ops.saturating_sub(ops_before);
            }
        }
        let confirmed = SessionFrame::Checkpoint {
            action_id: action_id.to_owned(),
            idempotency_key: idempotency_key.to_owned(),
            revision: next_rev,
            digest,
        };
        for target in peers {
            send_frame(&target, &confirmed);
        }
        send_frame(
            ws,
            &SessionFrame::Ack {
                ref_id: idempotency_key.to_owned(),
                seq,
                accepted: true,
            },
        );
        for kind in [
            TelemetryEventKind::CrdtCheckpoint,
            TelemetryEventKind::ActionCommitted,
        ] {
            self.telemetry.emit(
                TelemetryEvent::structural(
                    kind,
                    self.now_ms(),
                    &address.scope_key(),
                    address.kind.as_str(),
                    &address.resource_key,
                )
                .with_principal(principal)
                .with_metrics(bytes, latency, 0),
            );
        }
    }
}
