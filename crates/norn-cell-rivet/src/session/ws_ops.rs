//! Mutation, CRDT, stream, connector, and semantic checkpoint handlers for [`SessionActor`].

use std::borrow::Cow;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rivetkit::{Ctx, WebSocket};
use serde_json::{Value, json};

use crate::actor::now_ms;
use crate::telemetry::{TelemetryEvent, TelemetryEventKind};

use super::bridge::{CellActionOutcome, DEFAULT_CONNECTOR_RECEIVE_ACTION, dispatch_cell_action};
use super::capability::SessionCapability;
use super::frame::{
    MAX_OP_PAYLOAD_BYTES, MAX_UNCOMPACTED_OPS, SessionAddress, SessionFrame, SessionKind,
};
use super::{SessionActor, SessionState, send_frame, store};

struct SessionError {
    code: Cow<'static, str>,
    message: Cow<'static, str>,
    retryable: bool,
}

impl SessionError {
    fn permanent(
        code: impl Into<Cow<'static, str>>,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: false,
        }
    }

    fn retryable(
        code: impl Into<Cow<'static, str>>,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: true,
        }
    }

    fn send(self, ws: &WebSocket) {
        send_frame(
            ws,
            &SessionFrame::error(&self.code, self.message, self.retryable),
        );
    }
}

fn send_ack(ws: &WebSocket, ref_id: &str, seq: u64) {
    send_frame(
        ws,
        &SessionFrame::Ack {
            ref_id: ref_id.to_owned(),
            seq,
            accepted: true,
        },
    );
}

fn active_peers(state: &SessionState, exclude: Option<u64>, now: u64) -> Vec<WebSocket> {
    state
        .peers
        .values()
        .filter(|peer| {
            exclude.is_none_or(|id| peer.id != id)
                && peer.capability.as_ref().is_some_and(|cap| cap.exp_ms > now)
        })
        .map(|peer| peer.ws.clone())
        .collect()
}

struct PreparedCheckpoint {
    projected: Value,
    digest: String,
    next_rev: u64,
    seq: u64,
    ops_before: u32,
    snapshot: Vec<u8>,
    peers: Vec<WebSocket>,
}

impl SessionActor {
    fn emit_telemetry(
        &self,
        kind: TelemetryEventKind,
        address: &SessionAddress,
        principal: &str,
        refusal_code: Option<&str>,
        (bytes, latency): (u64, u64),
    ) {
        let mut event = TelemetryEvent::structural(
            kind,
            now_ms(),
            &address.scope_key(),
            address.kind.as_str(),
            &address.resource_key,
        )
        .with_principal(principal)
        .with_metrics(bytes, latency, 0);
        if let Some(code) = refusal_code {
            event = event.with_refusal_code(code);
        }
        self.telemetry.emit(event);
    }

    async fn bridge_action(
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        action_id: &str,
        idempotency_key: &str,
        bridge_auth: Option<&str>,
        input: Value,
    ) -> anyhow::Result<CellActionOutcome> {
        let client = ctx.client()?;
        dispatch_cell_action(
            &client,
            address,
            action_id,
            idempotency_key,
            bridge_auth,
            input,
        )
        .await
    }

    pub(super) async fn handle_op(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        id: u64,
        ws: &WebSocket,
        op_id: &str,
        payload_b64: &str,
    ) -> bool {
        if let Err(err) = self
            .handle_op_inner(ctx, address, id, ws, op_id, payload_b64)
            .await
        {
            err.send(ws);
        }
        true
    }

    async fn handle_op_inner(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        id: u64,
        ws: &WebSocket,
        op_id: &str,
        payload_b64: &str,
    ) -> Result<(), SessionError> {
        let Some((cap, _peer_id, bridge_auth)) = self.require_authenticated(id, ws).await else {
            return Ok(());
        };
        if !cap.mode.can_write() {
            return Err(SessionError::permanent(
                "authz.read_only",
                "write mode required for op",
            ));
        }
        let now = now_ms();
        let payload = URL_SAFE_NO_PAD.decode(payload_b64).map_err(|_err| {
            SessionError::permanent("session.invalid_payload", "payload_b64 must be base64url")
        })?;
        if payload.len() > MAX_OP_PAYLOAD_BYTES {
            return Err(SessionError::permanent(
                "session.payload_too_large",
                "op payload exceeds limit",
            ));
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
            return Err(SessionError::permanent(
                "session.locked",
                "session is locked for writes",
            ));
        }
        if !allowed {
            return Err(SessionError::retryable(
                "session.rate_limited",
                "op rate limit exceeded",
            ));
        }
        match address.kind {
            SessionKind::Crdt => {
                self.apply_crdt_op(ctx, id, ws, (op_id, payload_b64, &payload), now)
                    .await
            }
            SessionKind::Stream => {
                self.apply_stream_op(ctx, id, ws, (op_id, payload_b64, &payload), now)
                    .await
            }
            SessionKind::Connector => {
                self.apply_connector_op(
                    ctx,
                    address,
                    ws,
                    (op_id, &payload, now),
                    (&cap, bridge_auth.as_deref()),
                )
                .await
            }
            SessionKind::Presence => Err(SessionError::permanent(
                "session.invalid_op",
                "presence sessions accept presence frames only",
            )),
        }
    }

    async fn apply_crdt_op(
        &self,
        ctx: &Ctx<Self>,
        sender_id: u64,
        ws: &WebSocket,
        (op_id, payload_b64, payload): (&str, &str, &[u8]),
        now: u64,
    ) -> Result<(), SessionError> {
        let candidate_seq = {
            let state = self.state.lock().await;
            state
                .driver
                .validate_update(payload)
                .map_err(|error| SessionError::permanent("crdt.apply_failed", error.to_string()))?;
            state.seq.saturating_add(1)
        };
        let fresh = store::append_crdt_op(ctx.sql(), candidate_seq, op_id, payload, now)
            .await
            .map_err(|_error| {
                SessionError::retryable("session.storage_error", "failed to persist CRDT op")
            })?;
        if !fresh {
            send_ack(ws, op_id, self.state.lock().await.seq);
            return Ok(());
        }
        let (seq, compact_plan, fanout) = {
            let mut state = self.state.lock().await;
            state
                .driver
                .apply_update(payload)
                .map_err(|error| SessionError::permanent("crdt.apply_failed", error.to_string()))?;
            state.seq = state.seq.max(candidate_seq);
            state.uncompacted_ops = state.uncompacted_ops.saturating_add(1);
            let plan = (state.uncompacted_ops >= MAX_UNCOMPACTED_OPS).then(|| {
                let ops = state.uncompacted_ops;
                state.driver.export_snapshot().ok().map(|snap| (snap, ops))
            });
            (
                state.seq,
                plan.flatten(),
                active_peers(&state, Some(sender_id), now),
            )
        };
        if let Some((snapshot, ops)) = compact_plan
            && store::compact_crdt_snapshot(ctx.sql(), &snapshot, seq)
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
        send_ack(ws, op_id, seq);
        Ok(())
    }

    async fn apply_stream_op(
        &self,
        ctx: &Ctx<Self>,
        sender_id: u64,
        ws: &WebSocket,
        (op_id, payload_b64, payload): (&str, &str, &[u8]),
        now: u64,
    ) -> Result<(), SessionError> {
        let candidate_seq = self.state.lock().await.seq.saturating_add(1);
        let fresh = store::append_stream_entry(ctx.sql(), candidate_seq, op_id, payload, now)
            .await
            .map_err(|_error| {
                SessionError::retryable("session.storage_error", "failed to persist stream entry")
            })?;
        if !fresh {
            send_ack(ws, op_id, self.state.lock().await.seq);
            return Ok(());
        }
        let (seq, fanout) = {
            let mut state = self.state.lock().await;
            state.seq = state.seq.max(candidate_seq);
            (state.seq, active_peers(&state, Some(sender_id), now))
        };
        let frame = SessionFrame::Op {
            op_id: op_id.to_owned(),
            payload_b64: payload_b64.to_owned(),
            seq,
        };
        for target in fanout {
            send_frame(&target, &frame);
        }
        send_ack(ws, op_id, seq);
        Ok(())
    }

    async fn apply_connector_op(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        ws: &WebSocket,
        (op_id, payload, now): (&str, &[u8], u64),
        (cap, bridge_auth): (&SessionCapability, Option<&str>),
    ) -> Result<(), SessionError> {
        let seen = store::has_connector_dedupe(ctx.sql(), op_id)
            .await
            .map_err(|_error| {
                SessionError::retryable("session.storage_error", "connector dedupe failed")
            })?;
        if seen {
            send_ack(ws, op_id, self.state.lock().await.seq);
            return Ok(());
        }
        let parsed_event: Value = serde_json::from_slice(payload)
            .unwrap_or_else(|_| json!({ "rawB64": URL_SAFE_NO_PAD.encode(payload) }));
        let action_input = json!({
            "resourceKey": address.resource_key,
            "sessionKind": address.kind.as_str(),
            "eventId": op_id,
            "event": parsed_event,
        });
        let started = now_ms();
        let outcome = Self::bridge_action(
            ctx,
            address,
            DEFAULT_CONNECTOR_RECEIVE_ACTION,
            op_id,
            bridge_auth,
            action_input,
        )
        .await;
        let metrics = (
            u64::try_from(payload.len()).unwrap_or(u64::MAX),
            now_ms().saturating_sub(started),
        );
        self.emit_telemetry(
            TelemetryEventKind::ConnectorEvent,
            address,
            &cap.principal,
            None,
            metrics,
        );
        let answer = outcome.map_err(|_error| {
            SessionError::retryable("session.cell_bridge_unavailable", "CellActor unreachable")
        })?;
        if !answer.committed() {
            let code = answer
                .refusal_code
                .unwrap_or_else(|| "action.refused".to_owned());
            self.emit_telemetry(
                TelemetryEventKind::ActionRefused,
                address,
                &cap.principal,
                Some(&code),
                metrics,
            );
            return Err(SessionError::permanent(
                code,
                "CellActor refused connector event",
            ));
        }
        if let Err(error) = store::record_connector_dedupe(ctx.sql(), op_id, now).await {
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
        let _advanced = store::advance_seq(ctx.sql(), seq).await;
        self.emit_telemetry(
            TelemetryEventKind::ActionCommitted,
            address,
            &cap.principal,
            None,
            metrics,
        );
        send_ack(ws, op_id, seq);
        Ok(())
    }

    async fn prepare_checkpoint(&self, now: u64) -> Result<PreparedCheckpoint, SessionError> {
        let state = self.state.lock().await;
        if state.locked {
            return Err(SessionError::permanent(
                "session.locked",
                "session is locked",
            ));
        }
        let snapshot = state
            .driver
            .export_snapshot()
            .map_err(|error| SessionError::permanent("crdt.snapshot_failed", error.to_string()))?;
        Ok(PreparedCheckpoint {
            projected: state.driver.project_canonical_json(),
            digest: state.driver.canonical_digest(),
            next_rev: state.checkpoint_rev.saturating_add(1),
            seq: state.seq,
            ops_before: state.uncompacted_ops,
            snapshot,
            peers: active_peers(&state, None, now),
        })
    }

    pub(super) async fn handle_checkpoint(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        id: u64,
        ws: &WebSocket,
        action_id: &str,
        idempotency_key: &str,
    ) -> bool {
        if let Err(err) = self
            .handle_checkpoint_inner(ctx, address, id, ws, action_id, idempotency_key)
            .await
        {
            err.send(ws);
        }
        true
    }

    async fn handle_checkpoint_inner(
        &self,
        ctx: &Ctx<Self>,
        address: &SessionAddress,
        id: u64,
        ws: &WebSocket,
        action_id: &str,
        idempotency_key: &str,
    ) -> Result<(), SessionError> {
        let Some((cap, _peer_id, bridge_auth)) = self.require_authenticated(id, ws).await else {
            return Ok(());
        };
        if !cap.mode.can_write() {
            return Err(SessionError::permanent(
                "authz.read_only",
                "write mode required for checkpoint",
            ));
        }
        let _checkpoint_guard = self.checkpoint_lock.lock().await;
        let prepared = self.prepare_checkpoint(now_ms()).await?;
        let started = now_ms();
        let input = json!({
            "resourceKey": address.resource_key,
            "sessionKind": address.kind.as_str(),
            "revision": prepared.next_rev,
            "digest": prepared.digest,
            "state": prepared.projected,
        });
        let bytes = u64::try_from(prepared.snapshot.len()).unwrap_or(u64::MAX);
        let answer = Self::bridge_action(
            ctx,
            address,
            action_id,
            idempotency_key,
            bridge_auth.as_deref(),
            input,
        )
        .await
        .map_err(|_error| {
            SessionError::retryable("session.cell_bridge_unavailable", "CellActor unreachable")
        })?;
        let metrics = (bytes, now_ms().saturating_sub(started));
        if !answer.committed() {
            let code = answer
                .refusal_code
                .unwrap_or_else(|| "action.refused".to_owned());
            self.emit_telemetry(
                TelemetryEventKind::ActionRefused,
                address,
                &cap.principal,
                Some(&code),
                metrics,
            );
            return Err(SessionError::permanent(
                code,
                "CellActor refused checkpoint",
            ));
        }
        let _recorded =
            store::record_checkpoint(ctx.sql(), prepared.next_rev, &prepared.digest).await;
        let compacted = store::compact_crdt_snapshot(ctx.sql(), &prepared.snapshot, prepared.seq)
            .await
            .is_ok();
        {
            let mut state = self.state.lock().await;
            state.checkpoint_rev = prepared.next_rev;
            state.checkpoint_digest.clone_from(&prepared.digest);
            if compacted {
                state.uncompacted_ops = state.uncompacted_ops.saturating_sub(prepared.ops_before);
            }
        }
        let confirmed = SessionFrame::Checkpoint {
            action_id: action_id.to_owned(),
            idempotency_key: idempotency_key.to_owned(),
            revision: prepared.next_rev,
            digest: prepared.digest,
        };
        for target in prepared.peers {
            send_frame(&target, &confirmed);
        }
        send_ack(ws, idempotency_key, prepared.seq);
        for kind in [
            TelemetryEventKind::CrdtCheckpoint,
            TelemetryEventKind::ActionCommitted,
        ] {
            self.emit_telemetry(kind, address, &cap.principal, None, metrics);
        }
        Ok(())
    }
}
