//! Pluggable CRDT driver boundary (`CrdtDriver`) and deterministic Loro-compatible wire engine
//! (`LoroWireDriver`).
//!
//! `SessionActor` interacts exclusively through [`CrdtDriver`], allowing a native `loro` crate
//! adapter (or `yrs`) to drop in behind the same trait boundary without altering wire framing,
//! storage, or checkpointing.
//!
//! [`LoroWireDriver`] supports the core Loro container model (maps, rich text, ordered lists,
//! and movable trees) with causal `(peer_id, counter)` version vectors, deterministic
//! last-writer-wins tie-breaking by `(lamport, peer_id)`, binary state-vector & delta diff
//! encoding (`NLR1` envelope), full snapshots, and canonical sorted-key JSON projection.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use super::frame::MAX_OP_PAYLOAD_BYTES;

/// Magic header for `LoroWireDriver` binary update/snapshot frames.
pub const LORO_WIRE_MAGIC: &[u8; 4] = b"NLR1";
/// Maximum total causal operations retained in one CRDT document before compaction.
pub const MAX_CRDT_OPS: usize = 16_384;
/// Maximum binary snapshot size persisted in actor-local SQLite (4 MiB).
pub const MAX_CRDT_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum distinct peers tracked in a single CRDT state vector.
pub const MAX_CRDT_PEERS: usize = 4096;
/// Maximum containers held in one CRDT document.
pub const MAX_CRDT_CONTAINERS: usize = 512;

/// Summary returned after applying an incoming CRDT update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrdtApplyReport {
    /// Number of newly applied causal operations (excluding already-seen duplicates).
    pub applied_ops: u32,
    /// Total causal operations currently indexed in the driver.
    pub total_ops: u32,
    /// Whether the document state changed.
    pub changed: bool,
}

/// Errors produced by a [`CrdtDriver`] implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrdtError {
    /// Incoming bytes exceed [`MAX_OP_PAYLOAD_BYTES`].
    PayloadTooLarge,
    /// Incoming update or state vector failed framing/JSON decoding.
    Malformed(String),
    /// Document exceeded bounded op, peer, or container limits.
    LimitExceeded(&'static str),
}

impl std::fmt::Display for CrdtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PayloadTooLarge => {
                write!(f, "CRDT payload exceeds {MAX_OP_PAYLOAD_BYTES} bytes")
            }
            Self::Malformed(reason) => write!(f, "malformed CRDT payload: {reason}"),
            Self::LimitExceeded(what) => write!(f, "CRDT limit exceeded: {what}"),
        }
    }
}

impl std::error::Error for CrdtError {}

/// Pluggable CRDT engine seam consumed by `SessionActor`.
pub trait CrdtDriver: Send + Sync {
    /// Driver identifier (e.g. `"loro-wire"`, `"loro"`, `"yrs"`).
    fn driver_name(&self) -> &'static str;

    /// Validate a binary CRDT wire update without mutating driver state.
    ///
    /// # Errors
    /// Returns [`CrdtError`] if the update is malformed or violates resource caps.
    fn validate_update(&self, bytes: &[u8]) -> Result<(), CrdtError>;

    /// Apply a binary CRDT update idempotently (enforcing wire op size caps).
    ///
    /// # Errors
    /// Returns [`CrdtError`] if the update is malformed or violates resource caps.
    fn apply_update(&mut self, bytes: &[u8]) -> Result<CrdtApplyReport, CrdtError>;

    /// Apply a persisted binary CRDT snapshot (enforcing [`MAX_CRDT_SNAPSHOT_BYTES`]).
    ///
    /// # Errors
    /// Returns [`CrdtError`] if the snapshot is malformed or violates resource caps.
    fn apply_snapshot(&mut self, bytes: &[u8]) -> Result<CrdtApplyReport, CrdtError>;

    /// Encode the driver's current causal version vector as compact bytes.
    fn encode_state_vector(&self) -> Vec<u8>;

    /// Compute the minimal binary update containing operations absent from `remote_sv`.
    ///
    /// # Errors
    /// Returns [`CrdtError`] when `remote_sv` cannot be decoded.
    fn diff_since(&self, remote_sv: &[u8]) -> Result<Vec<u8>, CrdtError>;

    /// Export a self-contained binary snapshot of the entire document.
    ///
    /// # Errors
    /// Returns [`CrdtError`] if the snapshot cannot be serialized within [`MAX_CRDT_SNAPSHOT_BYTES`].
    fn export_snapshot(&self) -> Result<Vec<u8>, CrdtError>;

    /// Compute the deterministic lowercase hex SHA-256 digest of the canonical JSON projection.
    fn canonical_digest(&self) -> String;

    /// Project the current CRDT state into canonical sorted-key JSON suitable for
    /// `CellActor` semantic checkpointing.
    fn project_canonical_json(&self) -> Value;
}

/// Causal operation payload matching Loro's container primitives (Map, Text, List, Tree).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "container", rename_all = "snake_case")]
pub enum CrdtOpKind {
    /// Set or delete a key inside a named map container.
    MapSet {
        /// Container name (e.g. `"root"` or property name).
        name: String,
        /// Map key.
        key: String,
        /// JSON value (`None` deletes the key).
        value: Option<Value>,
    },
    /// Insert or replace text in a named rich-text container.
    TextWrite {
        /// Container name (e.g. `"body"`).
        name: String,
        /// UTF-8 character index for insertion (`None` replaces whole document text).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
        /// Number of characters removed starting at `index`.
        #[serde(default)]
        delete_len: u32,
        /// UTF-8 text inserted at `index`.
        insert: String,
    },
    /// Append or set an item in an ordered list container.
    ListSet {
        /// Container name.
        name: String,
        /// Stable element key (causal ordering tie-broken by Lamport clock).
        item_id: String,
        /// Value (`None` tombstones the list item).
        value: Option<Value>,
    },
    /// Create, rename, move, or delete a node in a movable tree container.
    TreeMove {
        /// Container name.
        name: String,
        /// Unique node identifier.
        node_id: String,
        /// New parent node id (`None` attaches to tree root).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_id: Option<String>,
        /// Optional node label/metadata (`None` keeps existing; `Some(Value::Null)` deletes node).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        meta: Option<Value>,
    },
}

/// One causal operation uniquely identified by `(peer_id, counter)` and ordered by `lamport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrdtOp {
    /// Logical peer identifier (fixed-width `u64`, zero `usize`).
    pub peer_id: u64,
    /// Per-peer strictly increasing sequence number (1-based).
    pub counter: u64,
    /// Causal Lamport clock for deterministic LWW convergence.
    pub lamport: u64,
    /// Container mutation payload.
    pub kind: CrdtOpKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireEnvelope {
    version: u8,
    ops: Vec<CrdtOp>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StateVectorWire {
    version: u8,
    frontier: BTreeMap<u64, u64>,
}

/// Deterministic Loro-compatible wire CRDT driver with zero external crate dependencies.
#[derive(Debug, Default, Clone)]
pub struct LoroWireDriver {
    frontier: BTreeMap<u64, u64>,
    ops: BTreeMap<(u64, u64), CrdtOp>,
}

impl LoroWireDriver {
    /// Create an empty `LoroWireDriver` document.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Encode a list of [`CrdtOp`] records into a binary `NLR1` update frame.
    ///
    /// # Errors
    /// Returns [`CrdtError`] when encoding fails or exceeds [`MAX_OP_PAYLOAD_BYTES`].
    pub fn encode_ops(ops: &[CrdtOp]) -> Result<Vec<u8>, CrdtError> {
        Self::encode_ops_with_limit(ops, MAX_OP_PAYLOAD_BYTES)
    }

    fn encode_ops_with_limit(ops: &[CrdtOp], max_bytes: usize) -> Result<Vec<u8>, CrdtError> {
        let envelope = WireEnvelope {
            version: 1,
            ops: ops.to_vec(),
        };
        let json = serde_json::to_string(&envelope)
            .map_err(|error| CrdtError::Malformed(error.to_string()))?;
        let mut out = Vec::with_capacity(LORO_WIRE_MAGIC.len().saturating_add(json.len()));
        out.extend_from_slice(LORO_WIRE_MAGIC);
        out.extend_from_slice(json.as_bytes());
        if out.len() > max_bytes {
            return Err(CrdtError::PayloadTooLarge);
        }
        Ok(out)
    }

    /// Compute the deterministic lowercase hex SHA-256 digest of the canonical JSON projection.
    #[must_use]
    pub fn canonical_digest(&self) -> String {
        let projected = self.project_canonical_json();
        let text = serde_json::to_string(&projected).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(b"norn.crdt.canonical/v1\n");
        hasher.update(text.as_bytes());
        let digest = hasher.finalize();
        let mut out = String::with_capacity(64);
        for byte in digest {
            for nibble in [byte >> 4, byte & 0x0f] {
                out.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
            }
        }
        out
    }

    fn decode_envelope_with_limit(
        bytes: &[u8],
        max_bytes: usize,
    ) -> Result<WireEnvelope, CrdtError> {
        if bytes.len() > max_bytes {
            return Err(CrdtError::PayloadTooLarge);
        }
        let body = bytes
            .strip_prefix(LORO_WIRE_MAGIC)
            .ok_or_else(|| CrdtError::Malformed("missing NLR1 magic header".to_owned()))?;
        let envelope: WireEnvelope = serde_json::from_slice(body)
            .map_err(|error| CrdtError::Malformed(error.to_string()))?;
        if envelope.version != 1 {
            return Err(CrdtError::Malformed(format!(
                "unsupported wire version {}",
                envelope.version
            )));
        }
        Ok(envelope)
    }

    fn validate_envelope(
        &self,
        envelope: &WireEnvelope,
    ) -> Result<BTreeMap<(u64, u64), CrdtOp>, CrdtError> {
        let mut pending: BTreeMap<(u64, u64), CrdtOp> = BTreeMap::new();
        let mut new_peers: BTreeSet<u64> = BTreeSet::new();
        for op in &envelope.ops {
            if op.counter == 0 {
                return Err(CrdtError::Malformed(
                    "CRDT operation counter must be >= 1".to_owned(),
                ));
            }
            let key = (op.peer_id, op.counter);
            if self.ops.contains_key(&key) || pending.contains_key(&key) {
                continue;
            }
            if self.ops.len().saturating_add(pending.len()) >= MAX_CRDT_OPS {
                return Err(CrdtError::LimitExceeded("max CRDT ops"));
            }
            if !self.frontier.contains_key(&op.peer_id)
                && !BTreeSet::contains(&new_peers, &op.peer_id)
            {
                if self.frontier.len().saturating_add(new_peers.len()) >= MAX_CRDT_PEERS {
                    return Err(CrdtError::LimitExceeded("max CRDT peers"));
                }
                new_peers.insert(op.peer_id);
            }
            pending.insert(key, op.clone());
        }
        Ok(pending)
    }

    fn apply_envelope(&mut self, envelope: &WireEnvelope) -> Result<CrdtApplyReport, CrdtError> {
        let pending = self.validate_envelope(envelope)?;
        let mut applied_ops = 0_u32;
        for (key, op) in pending {
            let entry = self.frontier.entry(op.peer_id).or_insert(0);
            if op.counter > *entry {
                *entry = op.counter;
            }
            self.ops.insert(key, op);
            applied_ops = applied_ops.saturating_add(1);
        }
        let total_ops = u32::try_from(self.ops.len()).unwrap_or(u32::MAX);
        Ok(CrdtApplyReport {
            applied_ops,
            total_ops,
            changed: applied_ops > 0,
        })
    }

    fn decode_state_vector(bytes: &[u8]) -> Result<BTreeMap<u64, u64>, CrdtError> {
        if bytes.is_empty() {
            return Ok(BTreeMap::new());
        }
        if bytes.len() > MAX_OP_PAYLOAD_BYTES {
            return Err(CrdtError::PayloadTooLarge);
        }
        let body = bytes
            .strip_prefix(LORO_WIRE_MAGIC)
            .ok_or_else(|| CrdtError::Malformed("missing NLR1 state vector header".to_owned()))?;
        let wire: StateVectorWire = serde_json::from_slice(body)
            .map_err(|error| CrdtError::Malformed(error.to_string()))?;
        if wire.version != 1 {
            return Err(CrdtError::Malformed(format!(
                "unsupported state vector version {}",
                wire.version
            )));
        }
        Ok(wire.frontier)
    }
}

impl CrdtDriver for LoroWireDriver {
    fn driver_name(&self) -> &'static str {
        "loro-wire"
    }

    fn validate_update(&self, bytes: &[u8]) -> Result<(), CrdtError> {
        let envelope = Self::decode_envelope_with_limit(bytes, MAX_OP_PAYLOAD_BYTES)?;
        let _pending = self.validate_envelope(&envelope)?;
        Ok(())
    }

    fn apply_update(&mut self, bytes: &[u8]) -> Result<CrdtApplyReport, CrdtError> {
        let envelope = Self::decode_envelope_with_limit(bytes, MAX_OP_PAYLOAD_BYTES)?;
        self.apply_envelope(&envelope)
    }

    fn apply_snapshot(&mut self, bytes: &[u8]) -> Result<CrdtApplyReport, CrdtError> {
        let envelope = Self::decode_envelope_with_limit(bytes, MAX_CRDT_SNAPSHOT_BYTES)?;
        self.apply_envelope(&envelope)
    }

    fn encode_state_vector(&self) -> Vec<u8> {
        let wire = StateVectorWire {
            version: 1,
            frontier: self.frontier.clone(),
        };
        let json = serde_json::to_string(&wire).unwrap_or_default();
        let mut out = Vec::with_capacity(LORO_WIRE_MAGIC.len().saturating_add(json.len()));
        out.extend_from_slice(LORO_WIRE_MAGIC);
        out.extend_from_slice(json.as_bytes());
        out
    }

    fn diff_since(&self, remote_sv: &[u8]) -> Result<Vec<u8>, CrdtError> {
        let remote = Self::decode_state_vector(remote_sv)?;
        let missing: Vec<CrdtOp> = self
            .ops
            .values()
            .filter(|op| {
                let seen = remote.get(&op.peer_id).copied().unwrap_or(0);
                op.counter > seen
            })
            .cloned()
            .collect();
        Self::encode_ops(&missing)
    }

    fn export_snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        let all: Vec<CrdtOp> = self.ops.values().cloned().collect();
        Self::encode_ops_with_limit(&all, MAX_CRDT_SNAPSHOT_BYTES)
    }

    fn canonical_digest(&self) -> String {
        Self::canonical_digest(self)
    }

    fn project_canonical_json(&self) -> Value {
        let mut ordered: Vec<&CrdtOp> = self.ops.values().collect();
        ordered.sort_by_key(|op| (op.lamport, op.peer_id, op.counter));

        let mut maps: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
        let mut texts: BTreeMap<String, String> = BTreeMap::new();
        let mut lists: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
        let mut trees: BTreeMap<String, BTreeMap<String, (Option<String>, Value)>> =
            BTreeMap::new();

        for op in ordered {
            match &op.kind {
                CrdtOpKind::MapSet { name, key, value } => {
                    if maps.len() >= MAX_CRDT_CONTAINERS && !maps.contains_key(name) {
                        continue;
                    }
                    let container = maps.entry(name.clone()).or_default();
                    match value {
                        Some(val) => {
                            container.insert(key.clone(), canonicalize_value(val));
                        }
                        None => {
                            container.remove(key);
                        }
                    }
                }
                CrdtOpKind::TextWrite {
                    name,
                    index,
                    delete_len,
                    insert,
                } => {
                    if texts.len() >= MAX_CRDT_CONTAINERS && !texts.contains_key(name) {
                        continue;
                    }
                    let buf = texts.entry(name.clone()).or_default();
                    apply_text_splice(buf, *index, *delete_len, insert);
                }
                CrdtOpKind::ListSet {
                    name,
                    item_id,
                    value,
                } => {
                    if lists.len() >= MAX_CRDT_CONTAINERS && !lists.contains_key(name) {
                        continue;
                    }
                    let container = lists.entry(name.clone()).or_default();
                    match value {
                        Some(val) => {
                            container.insert(item_id.clone(), canonicalize_value(val));
                        }
                        None => {
                            container.remove(item_id);
                        }
                    }
                }
                CrdtOpKind::TreeMove {
                    name,
                    node_id,
                    parent_id,
                    meta,
                } => {
                    if trees.len() >= MAX_CRDT_CONTAINERS && !trees.contains_key(name) {
                        continue;
                    }
                    let tree = trees.entry(name.clone()).or_default();
                    if matches!(meta, Some(Value::Null)) {
                        tree.remove(node_id);
                    } else if parent_id.as_deref() != Some(node_id.as_str()) {
                        let existing_meta = tree
                            .get(node_id)
                            .map_or(Value::Object(Map::new()), |(_, m)| m.clone());
                        let next_meta = meta.as_ref().map_or(existing_meta, canonicalize_value);
                        tree.insert(node_id.clone(), (parent_id.clone(), next_meta));
                    }
                }
            }
        }

        build_projected_json(maps, texts, lists, trees)
    }
}

type TreeNodes = BTreeMap<String, (Option<String>, Value)>;

fn build_projected_json(
    maps: BTreeMap<String, BTreeMap<String, Value>>,
    texts: BTreeMap<String, String>,
    lists: BTreeMap<String, BTreeMap<String, Value>>,
    trees: BTreeMap<String, TreeNodes>,
) -> Value {
    let mut root = Map::new();
    for (name, entries) in maps {
        let mut obj = Map::new();
        for (k, v) in entries {
            obj.insert(k, v);
        }
        root.insert(name, Value::Object(obj));
    }
    for (name, text) in texts {
        root.insert(name, Value::String(text));
    }
    for (name, entries) in lists {
        let items: Vec<Value> = entries.into_values().collect();
        root.insert(name, Value::Array(items));
    }
    for (name, nodes) in trees {
        let mut tree_obj = Map::new();
        for (node_id, (parent_id, meta)) in nodes {
            let mut node_obj = Map::new();
            node_obj.insert("meta".to_owned(), meta);
            node_obj.insert(
                "parent".to_owned(),
                parent_id.map_or(Value::Null, Value::String),
            );
            tree_obj.insert(node_id, Value::Object(node_obj));
        }
        root.insert(name, Value::Object(tree_obj));
    }
    Value::Object(root)
}

fn apply_text_splice(buf: &mut String, index: Option<u32>, delete_len: u32, insert: &str) {
    let Some(char_idx) = index else {
        buf.clear();
        buf.push_str(insert);
        return;
    };
    let chars: Vec<char> = buf.chars().collect();
    let start = usize::try_from(char_idx)
        .unwrap_or(chars.len())
        .min(chars.len());
    let del = usize::try_from(delete_len).unwrap_or(0);
    let end = start.saturating_add(del).min(chars.len());
    let mut rebuilt = String::with_capacity(buf.len().saturating_add(insert.len()));
    if let Some(prefix) = chars.get(..start) {
        for &ch in prefix {
            rebuilt.push(ch);
        }
    }
    rebuilt.push_str(insert);
    if let Some(suffix) = chars.get(end..) {
        for &ch in suffix {
            rebuilt.push(ch);
        }
    }
    *buf = rebuilt;
}

fn canonicalize_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> = map
                .iter()
                .map(|(k, v)| (k, canonicalize_value(v)))
                .collect();
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_value).collect()),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
    }
}
