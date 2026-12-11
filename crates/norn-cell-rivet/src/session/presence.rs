//! Ephemeral RAM-only presence, cursors, and typing indicators for `SessionActor`.
//!
//! Presence state is never written to SQLite: updates fan out in memory across connected
//! peer sockets, expire automatically by TTL, prune immediately on disconnect, and clear
//! completely when the actor sleeps.

use std::collections::BTreeMap;

use serde_json::Value;

use super::frame::{
    DEFAULT_PRESENCE_TTL_MS, MAX_PEERS_PER_SESSION, MAX_PRESENCE_TTL_MS, PresenceCursor,
    SessionFrame,
};

/// One active peer's ephemeral presence record held in actor RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerPresence {
    /// Connected peer identifier (opaque per-socket id).
    pub peer_id: String,
    /// Authenticated principal identifier (used for live revocation pruning).
    pub principal: String,
    /// Optional active selection cursor.
    pub cursor: Option<PresenceCursor>,
    /// Whether the peer is actively typing.
    pub typing: bool,
    /// Optional bounded application presence state.
    pub state: Option<Value>,
    /// Absolute expiry timestamp in Unix milliseconds.
    pub expires_at_ms: u64,
}

impl PeerPresence {
    /// Convert this record into a wire [`SessionFrame::Presence`] frame.
    #[must_use]
    pub fn to_frame(&self, now_ms: u64) -> SessionFrame {
        let remaining = self.expires_at_ms.saturating_sub(now_ms);
        let ttl_ms = u32::try_from(remaining).unwrap_or(MAX_PRESENCE_TTL_MS);
        SessionFrame::Presence {
            peer_id: self.peer_id.clone(),
            cursor: self.cursor.clone(),
            typing: self.typing,
            state: self.state.clone(),
            ttl_ms,
        }
    }
}

/// Bounded in-memory presence registry for one `SessionActor`.
#[derive(Debug, Default)]
pub struct PresenceMap {
    entries: BTreeMap<String, PeerPresence>,
    peak_peers: u32,
}

impl PresenceMap {
    /// Insert or refresh one peer's ephemeral presence. Returns whether a new peak peer
    /// count was reached along with the clamped entry.
    ///
    /// # Errors
    /// Returns an error when the session has already reached [`MAX_PEERS_PER_SESSION`].
    pub fn upsert(
        &mut self,
        peer_id: String,
        principal: String,
        cursor: Option<PresenceCursor>,
        typing: bool,
        state: Option<Value>,
        timing: (u32, u64),
    ) -> Result<(PeerPresence, Option<u32>), &'static str> {
        let (ttl_ms, now_ms) = timing;
        self.prune_expired(now_ms);
        if !self.entries.contains_key(&peer_id) && self.entries.len() >= MAX_PEERS_PER_SESSION {
            return Err("session.too_many_peers");
        }
        let clamped_ttl = if ttl_ms == 0 {
            DEFAULT_PRESENCE_TTL_MS
        } else {
            ttl_ms.min(MAX_PRESENCE_TTL_MS)
        };
        let entry = PeerPresence {
            peer_id: peer_id.clone(),
            principal,
            cursor,
            typing,
            state,
            expires_at_ms: now_ms.saturating_add(u64::from(clamped_ttl)),
        };
        self.entries.insert(peer_id, entry.clone());
        let count = u32::try_from(self.entries.len()).unwrap_or(u32::MAX);
        let new_peak = if count > self.peak_peers {
            self.peak_peers = count;
            Some(count)
        } else {
            None
        };
        Ok((entry, new_peak))
    }

    /// Remove a single peer immediately upon socket disconnect.
    pub fn remove_peer(&mut self, peer_id: &str) -> bool {
        self.entries.remove(peer_id).is_some()
    }

    /// Remove all presence entries belonging to a revoked principal.
    pub fn remove_principal(&mut self, principal: &str) -> Vec<String> {
        let removed: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.principal == principal)
            .map(|(peer_id, _)| peer_id.clone())
            .collect();
        for peer_id in &removed {
            self.entries.remove(peer_id);
        }
        removed
    }

    /// Drop any expired entries as of `now_ms`.
    pub fn prune_expired(&mut self, now_ms: u64) {
        self.entries.retain(|_, entry| entry.expires_at_ms > now_ms);
    }

    /// Snapshot all currently live peer presence frames.
    #[must_use]
    pub fn snapshot_frames(&mut self, now_ms: u64) -> Vec<SessionFrame> {
        self.prune_expired(now_ms);
        self.entries
            .values()
            .map(|entry| entry.to_frame(now_ms))
            .collect()
    }

    /// Clear all ephemeral entries (invoked on actor hibernation / sleep).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Number of currently active presence entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no peers currently hold presence state.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Highest concurrent peer presence count observed since actor wake.
    #[must_use]
    pub const fn peak_peers(&self) -> u32 {
        self.peak_peers
    }
}
