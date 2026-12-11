//! Unified wire framing (`SessionFrame`) and explicit protocol bounds (`MAX_*`) for
//! `SessionActor` over WebSocket subprotocol `norn.session.v1`.
//!
//! Every serialized integer field uses fixed-width types (`u64`, `u32`, `u16`, `u8`) to honor
//! `no-wire-usize` across native and WebAssembly peers.

use serde::{Deserialize, Serialize};

/// WebSocket subprotocol negotiated by `SessionActor` clients.
pub const SESSION_PROTOCOL: &str = "norn.session.v1";
/// Maximum UTF-8 byte length of a single serialized `SessionFrame`.
pub const MAX_SESSION_FRAME_BYTES: usize = 256 * 1024;
/// Maximum raw byte length of a single CRDT op or update payload before base64 encoding.
pub const MAX_OP_PAYLOAD_BYTES: usize = 128 * 1024;
/// Maximum JSON byte length of an ephemeral `Presence` payload.
pub const MAX_PRESENCE_BYTES: usize = 4 * 1024;
/// Maximum concurrent peer sockets hosted by one `SessionActor`.
pub const MAX_PEERS_PER_SESSION: usize = 256;
/// Maximum inbound WebSocket frames buffered per peer before shedding slow readers.
pub const MAX_QUEUED_SESSION_FRAMES: usize = 64;
/// Sustained op frames allowed per peer per second (token bucket rate limit).
pub const MAX_OPS_PER_SECOND: u32 = 120;
/// Maximum uncompacted CRDT ops buffered before triggering automatic compaction.
pub const MAX_UNCOMPACTED_OPS: u32 = 512;
/// Maximum connector dedupe event keys retained per connector session.
pub const MAX_DEDUPE_ENTRIES: usize = 4096;
/// Maximum stream replay entries retained per resumable stream session.
pub const MAX_STREAM_BUFFER: usize = 1024;
/// Maximum length of an identifier string (`op_id`, `peer_id`, `action_id`, `ref_id`).
pub const MAX_FRAME_ID_BYTES: usize = 128;
/// Maximum length of a resource key segment in `session/{kind}/{orgId}/{envId}/{resourceKey}`.
pub const MAX_RESOURCE_KEY_BYTES: usize = 160;
/// Maximum TTL accepted for an ephemeral presence update, in milliseconds.
pub const MAX_PRESENCE_TTL_MS: u32 = 60_000;
/// Default TTL for an ephemeral presence update when a client supplies 0, in milliseconds.
pub const DEFAULT_PRESENCE_TTL_MS: u32 = 15_000;
/// Idle grace period after the last peer leaves before scheduling hibernation, in milliseconds.
pub const IDLE_HIBERNATE_MS: u64 = 30_000;
/// Internal router hello frame type used over the engine WebSocket gateway.
pub const SESSION_HELLO: &str = "norn.session.hello";

/// The four unified stateful realtime planes served by [`crate::session::SessionActor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// Collaborative Loro CRDT document room.
    Crdt,
    /// Ephemeral presence, cursors, and typing indicators.
    Presence,
    /// Long-lived external connector socket (WhatsApp/Slack/IMAP/webhooks).
    Connector,
    /// Resumable ordered event/token stream with persisted cursor.
    Stream,
}

impl SessionKind {
    /// Parse a wire or URL path segment into a [`SessionKind`].
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "crdt" => Some(Self::Crdt),
            "presence" => Some(Self::Presence),
            "connector" => Some(Self::Connector),
            "stream" => Some(Self::Stream),
            _ => None,
        }
    }

    /// Canonical lowercase path/wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Crdt => "crdt",
            Self::Presence => "presence",
            Self::Connector => "connector",
            Self::Stream => "stream",
        }
    }
}

/// Canonical Rivet actor address for a session:
/// `session/{kind}/{orgId}/{envId}/{resourceKey}`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionAddress {
    /// Session plane kind.
    pub kind: SessionKind,
    /// Owning organization identifier.
    pub org_id: String,
    /// Owning environment identifier.
    pub environment_id: String,
    /// Scoped resource key (e.g. `doc:invoice_42`, `wa:acct_1`).
    pub resource_key: String,
}

impl SessionAddress {
    /// Construct and validate a canonical [`SessionAddress`].
    ///
    /// # Errors
    /// Returns a descriptive reason if any segment violates identifier or byte bounds.
    pub fn new(
        kind: SessionKind,
        org_id: impl Into<String>,
        environment_id: impl Into<String>,
        resource_key: impl Into<String>,
    ) -> Result<Self, String> {
        let org_id = org_id.into();
        let environment_id = environment_id.into();
        let resource_key = resource_key.into();
        if !valid_scope_segment(&org_id, 128) {
            return Err("invalid orgId in session address".to_owned());
        }
        if !valid_scope_segment(&environment_id, 64) {
            return Err("invalid environmentId in session address".to_owned());
        }
        if !valid_resource_key(&resource_key) {
            return Err("invalid resourceKey in session address".to_owned());
        }
        Ok(Self {
            kind,
            org_id,
            environment_id,
            resource_key,
        })
    }

    /// Canonical Rivet actor key string (`session/{kind}/{orgId}/{envId}/{resourceKey}`).
    #[must_use]
    pub fn actor_key(&self) -> String {
        format!(
            "session/{}/{}/{}/{}",
            self.kind.as_str(),
            self.org_id,
            self.environment_id,
            self.resource_key
        )
    }

    /// Canonical tenant scope key (`{orgId}/{envId}`).
    #[must_use]
    pub fn scope_key(&self) -> String {
        format!("{}/{}", self.org_id, self.environment_id)
    }

    /// Parse a canonical actor key `session/{kind}/{orgId}/{envId}/{resourceKey}`.
    ///
    /// # Errors
    /// Returns an error when the key does not have five well-formed segments.
    pub fn parse_actor_key(key: &str) -> Result<Self, String> {
        let mut parts = key.splitn(5, '/');
        let (Some("session"), Some(kind_raw), Some(org_id), Some(env_id), Some(resource_key)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(
                "session key must be session/{kind}/{orgId}/{envId}/{resourceKey}".to_owned(),
            );
        };
        let kind = SessionKind::parse(kind_raw)
            .ok_or_else(|| format!("unknown session kind {kind_raw:?}"))?;
        Self::new(kind, org_id, env_id, resource_key)
    }
}

fn valid_scope_segment(part: &str, max_len: usize) -> bool {
    let bytes = part.as_bytes();
    (1..=max_len).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte))
}

/// Validate a session resource key segment (`1..=MAX_RESOURCE_KEY_BYTES`, ASCII safe).
#[must_use]
pub fn valid_resource_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    (1..=MAX_RESOURCE_KEY_BYTES).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(byte))
        && !key.contains("..")
}

/// Validate a short frame identifier (`op_id`, `peer_id`, `ref_id`).
#[must_use]
pub fn valid_frame_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=MAX_FRAME_ID_BYTES).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-/".contains(byte))
}

/// Validate a Norn action identifier interpolated into `/v1/actions/{action_id}`.
/// Disallows slashes, `..`, and path-segment breakouts.
#[must_use]
pub fn valid_action_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=MAX_FRAME_ID_BYTES).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(|byte| *byte != b'.')
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte))
        && !id.contains("..")
}

/// Optional ephemeral cursor position carried inside [`SessionFrame::Presence`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceCursor {
    /// Target field, container, or document path.
    pub field: String,
    /// Anchor character/element offset.
    pub anchor: u32,
    /// Head character/element offset.
    pub head: u32,
}

/// Unified wire frame exchanged on `SessionActor` `WebSockets` (`norn.session.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionFrame {
    /// Authenticate a peer using a `CellActor`-minted signed session capability.
    Auth {
        /// Compact signed session capability token (`nses1.<payload>.<mac>`).
        capability: String,
    },
    /// Exchange CRDT state vectors / diffs or stream resume cursors.
    Sync {
        /// Base64url-encoded state vector (empty for full snapshot / initial sync).
        state_vector_b64: String,
        /// Optional base64url-encoded delta update or snapshot bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        update_b64: Option<String>,
        /// Monotonic session sequence number.
        seq: u64,
    },
    /// Submit or broadcast a single CRDT op, connector event, or stream chunk.
    Op {
        /// Idempotent operation identifier (`1..=MAX_FRAME_ID_BYTES`).
        op_id: String,
        /// Base64url-encoded operation payload (at most [`MAX_OP_PAYLOAD_BYTES`] decoded).
        payload_b64: String,
        /// Monotonic session sequence assigned by the actor (0 when sent by client).
        seq: u64,
    },
    /// Ephemeral RAM-only presence, cursor, or typing state update.
    Presence {
        /// Peer identifier (stamped authoritatively by the actor on fan-out).
        peer_id: String,
        /// Optional selection cursor.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<PresenceCursor>,
        /// Whether the peer is actively typing.
        #[serde(default)]
        typing: bool,
        /// Optional bounded ephemeral state (e.g. color, viewport).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state: Option<serde_json::Value>,
        /// Requested entry TTL in milliseconds (clamped to [`MAX_PRESENCE_TTL_MS`]).
        #[serde(default)]
        ttl_ms: u32,
    },
    /// Request or confirm a semantic checkpoint from `SessionActor` to `CellActor`.
    Checkpoint {
        /// Target Norn action id (e.g. `doc.checkpoint`).
        action_id: String,
        /// Stable idempotency key for the Cell action dispatch.
        idempotency_key: String,
        /// Checkpoint revision number.
        revision: u64,
        /// Lowercase hex SHA-256 digest of the canonical projected JSON state.
        digest: String,
    },
    /// Live revocation notice delivered before kicking a revoked peer.
    Revoke {
        /// Revoked principal subject id.
        principal: String,
        /// Human-readable revocation reason.
        reason: String,
        /// Revocation timestamp in Unix milliseconds.
        revoked_at_ms: u64,
    },
    /// Positive or negative acknowledgement for a peer frame.
    Ack {
        /// Identifier of the acknowledged frame (`op_id`, `idempotency_key`, or `"auth"`).
        ref_id: String,
        /// Current actor sequence number.
        seq: u64,
        /// Whether the frame was accepted.
        accepted: bool,
    },
    /// Structured protocol or authorization error frame.
    Error {
        /// Stable machine error code (`session.*`, `authz.*`, `crdt.*`).
        code: String,
        /// Concise diagnostic message.
        message: String,
        /// Whether the client may retry after backoff.
        retryable: bool,
    },
}

impl SessionFrame {
    /// Serialize this frame to UTF-8 JSON text, enforcing [`MAX_SESSION_FRAME_BYTES`].
    ///
    /// # Errors
    /// Returns an error if serialization fails or the encoded frame exceeds the wire bound.
    pub fn to_wire_text(&self) -> Result<String, String> {
        let text = serde_json::to_string(self).map_err(|error| error.to_string())?;
        if text.len() > MAX_SESSION_FRAME_BYTES {
            return Err(format!(
                "session frame exceeds {MAX_SESSION_FRAME_BYTES} byte limit"
            ));
        }
        Ok(text)
    }

    /// Parse and validate a wire UTF-8 text frame against [`MAX_SESSION_FRAME_BYTES`].
    ///
    /// # Errors
    /// Returns an error code and message when the frame is oversize, malformed, or violates field bounds.
    pub fn from_wire_text(raw: &str) -> Result<Self, (&'static str, String)> {
        if raw.len() > MAX_SESSION_FRAME_BYTES {
            return Err((
                "session.frame_too_large",
                format!("frame exceeds {MAX_SESSION_FRAME_BYTES} bytes"),
            ));
        }
        let frame: Self = serde_json::from_str(raw).map_err(|_error| {
            (
                "session.malformed_frame",
                "invalid session frame JSON".to_owned(),
            )
        })?;
        frame.validate_bounds()?;
        Ok(frame)
    }

    fn validate_bounds(&self) -> Result<(), (&'static str, String)> {
        match self {
            Self::Auth { capability } => {
                if capability.is_empty() || capability.len() > 8192 {
                    return Err((
                        "session.invalid_capability",
                        "capability token length out of bounds".to_owned(),
                    ));
                }
            }
            Self::Op {
                op_id, payload_b64, ..
            } => {
                if !valid_frame_id(op_id) {
                    return Err(("session.invalid_id", "invalid op_id".to_owned()));
                }
                let max_b64 = (MAX_OP_PAYLOAD_BYTES.saturating_mul(4) / 3).saturating_add(8);
                if payload_b64.len() > max_b64 {
                    return Err((
                        "session.payload_too_large",
                        format!("op payload exceeds {MAX_OP_PAYLOAD_BYTES} bytes"),
                    ));
                }
            }
            Self::Presence { cursor, state, .. } => {
                if let Some(cursor) = cursor
                    && cursor.field.len() > MAX_FRAME_ID_BYTES
                {
                    return Err((
                        "session.presence_too_large",
                        format!("presence cursor field exceeds {MAX_FRAME_ID_BYTES} bytes"),
                    ));
                }
                if let Some(state) = state {
                    let encoded = serde_json::to_string(state).unwrap_or_default();
                    if encoded.len() > MAX_PRESENCE_BYTES {
                        return Err((
                            "session.presence_too_large",
                            format!("presence state exceeds {MAX_PRESENCE_BYTES} bytes"),
                        ));
                    }
                }
            }
            Self::Checkpoint {
                action_id,
                idempotency_key,
                ..
            } => {
                if !valid_action_id(action_id) || !valid_frame_id(idempotency_key) {
                    return Err((
                        "session.invalid_checkpoint",
                        "checkpoint action_id and idempotency_key must be valid ids".to_owned(),
                    ));
                }
            }
            Self::Revoke {
                principal, reason, ..
            } => {
                if principal.is_empty() || principal.len() > MAX_FRAME_ID_BYTES {
                    return Err((
                        "session.invalid_id",
                        "revoke principal length out of bounds".to_owned(),
                    ));
                }
                if reason.len() > 512 {
                    return Err((
                        "session.frame_too_large",
                        "revoke reason exceeds 512 bytes".to_owned(),
                    ));
                }
            }
            Self::Sync { .. } | Self::Ack { .. } | Self::Error { .. } => {}
        }
        Ok(())
    }

    /// Construct a structured [`SessionFrame::Error`].
    #[must_use]
    pub fn error(code: &str, message: impl Into<String>, retryable: bool) -> Self {
        Self::Error {
            code: code.to_owned(),
            message: message.into(),
            retryable,
        }
    }
}
