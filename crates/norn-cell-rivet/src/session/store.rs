//! Hibernatable actor-local SQLite persistence for `SessionActor`.
//!
//! Stores CRDT snapshots and uncompacted op logs, connector credentials/state and bounded
//! dedupe windows, resumable stream cursors and replay buffers, live principal revocations,
//! and outbound Cell → Session idempotency keys. Ephemeral presence is never persisted here.

use std::collections::BTreeMap;

use anyhow::{Context as _, Result};
use rivetkit::{BindParam, ColumnValue, SqliteDb};

use super::frame::{MAX_DEDUPE_ENTRIES, MAX_STREAM_BUFFER};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS _norn_session_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    address TEXT NOT NULL,
    locked INTEGER NOT NULL DEFAULT 0,
    seq INTEGER NOT NULL DEFAULT 0,
    checkpoint_rev INTEGER NOT NULL DEFAULT 0,
    checkpoint_digest TEXT NOT NULL DEFAULT '',
    connector_cursor TEXT NOT NULL DEFAULT '',
    connector_state BLOB NOT NULL DEFAULT X''
);
CREATE TABLE IF NOT EXISTS _norn_session_crdt_snapshot (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    snapshot BLOB NOT NULL,
    compacted_seq INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS _norn_session_crdt_ops (
    seq INTEGER PRIMARY KEY,
    op_id TEXT NOT NULL UNIQUE,
    payload BLOB NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS _norn_session_connector_dedupe (
    event_key TEXT PRIMARY KEY,
    seen_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS _norn_session_stream (
    seq INTEGER PRIMARY KEY,
    event_id TEXT NOT NULL UNIQUE,
    payload BLOB NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS _norn_session_revocations (
    principal TEXT PRIMARY KEY,
    reason TEXT NOT NULL,
    revoked_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS _norn_session_outbound_dedupe (
    idempotency_key TEXT PRIMARY KEY,
    command_kind TEXT NOT NULL,
    applied_at_ms INTEGER NOT NULL
);
";

/// Hydrated durable snapshot loaded when a `SessionActor` wakes from hibernation.
#[derive(Debug, Default)]
pub struct HydratedSession {
    /// Whether the session is administratively locked against writes.
    pub locked: bool,
    /// Highest committed monotonic sequence number.
    pub seq: u64,
    /// Last semantic checkpoint revision persisted to `CellActor`.
    pub checkpoint_rev: u64,
    /// Hex SHA-256 digest of the last semantic checkpoint.
    pub checkpoint_digest: String,
    /// Compacted CRDT snapshot bytes, if present.
    pub crdt_snapshot: Option<Vec<u8>>,
    /// Uncompacted CRDT ops since the last compaction.
    pub crdt_ops: Vec<(u64, Vec<u8>)>,
    /// Active principal revocations (`principal -> (reason, revoked_at_ms, expires_at_ms)`).
    pub revocations: BTreeMap<String, (String, u64, u64)>,
}

/// One persisted resumable stream entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamEntry {
    /// Monotonic stream cursor sequence number.
    pub seq: u64,
    /// Stable event identifier.
    pub event_id: String,
    /// Raw payload bytes.
    pub payload: Vec<u8>,
}

fn col_i64(value: Option<&ColumnValue>) -> Option<i64> {
    match value {
        Some(ColumnValue::Integer(v)) => Some(*v),
        Some(
            ColumnValue::Null | ColumnValue::Float(_) | ColumnValue::Text(_) | ColumnValue::Blob(_),
        )
        | None => None,
    }
}

fn col_u64(value: Option<&ColumnValue>) -> u64 {
    col_i64(value)
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0)
}

fn col_text(value: Option<&ColumnValue>) -> Option<String> {
    match value {
        Some(ColumnValue::Text(v)) => Some(v.clone()),
        Some(
            ColumnValue::Null
            | ColumnValue::Integer(_)
            | ColumnValue::Float(_)
            | ColumnValue::Blob(_),
        )
        | None => None,
    }
}

fn col_blob(value: Option<&ColumnValue>) -> Option<Vec<u8>> {
    match value {
        Some(ColumnValue::Blob(v)) => Some(v.clone()),
        Some(
            ColumnValue::Null
            | ColumnValue::Integer(_)
            | ColumnValue::Float(_)
            | ColumnValue::Text(_),
        )
        | None => None,
    }
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Ensure all `_norn_session_*` tables exist and initialize the metadata row for `address`.
///
/// # Errors
/// Returns a storage error when SQLite initialization fails.
pub async fn ensure_schema(db: &SqliteDb, address: &str) -> Result<()> {
    db.exec(SCHEMA)
        .await
        .context("initialize session actor schema")?;
    db.run(
        "INSERT OR IGNORE INTO _norn_session_meta (id, address) VALUES (1, ?1)",
        Some(vec![BindParam::Text(address.to_owned())]),
    )
    .await
    .context("seed session metadata row")?;
    Ok(())
}

/// Hydrate durable state from SQLite on actor wake, pruning expired revocations as of `now_ms`.
///
/// # Errors
/// Returns a storage error when queries fail.
pub async fn hydrate(db: &SqliteDb, now_ms: u64) -> Result<HydratedSession> {
    let mut out = HydratedSession::default();
    let meta = db
        .query(
            "SELECT locked, seq, checkpoint_rev, checkpoint_digest FROM _norn_session_meta WHERE id = 1",
            None,
        )
        .await
        .context("read session meta")?;
    if let Some(row) = meta.rows.first() {
        out.locked = col_i64(row.first()).unwrap_or(0) != 0;
        out.seq = col_u64(row.get(1));
        out.checkpoint_rev = col_u64(row.get(2));
        out.checkpoint_digest = col_text(row.get(3)).unwrap_or_default();
    }

    let snap = db
        .query(
            "SELECT snapshot FROM _norn_session_crdt_snapshot WHERE id = 1",
            None,
        )
        .await
        .context("read CRDT snapshot")?;
    if let Some(row) = snap.rows.first() {
        out.crdt_snapshot = col_blob(row.first());
    }

    let ops = db
        .query(
            "SELECT seq, payload FROM _norn_session_crdt_ops ORDER BY seq ASC",
            None,
        )
        .await
        .context("read CRDT op log")?;
    for row in &ops.rows {
        let seq = col_u64(row.first());
        if let Some(payload) = col_blob(row.get(1)) {
            out.crdt_ops.push((seq, payload));
        }
    }

    db.run(
        "DELETE FROM _norn_session_revocations WHERE expires_at_ms <= ?1",
        Some(vec![BindParam::Integer(signed(now_ms))]),
    )
    .await
    .context("prune expired session revocations")?;

    let revocations = db
        .query(
            "SELECT principal, reason, revoked_at_ms, expires_at_ms FROM _norn_session_revocations",
            None,
        )
        .await
        .context("read session revocations")?;
    for row in &revocations.rows {
        if let Some(principal) = col_text(row.first()) {
            let reason = col_text(row.get(1)).unwrap_or_default();
            let revoked_at = col_u64(row.get(2));
            let expires_at = col_u64(row.get(3));
            out.revocations
                .insert(principal, (reason, revoked_at, expires_at));
        }
    }
    Ok(out)
}

/// Append one CRDT op idempotently and advance the durable sequence counter.
///
/// # Errors
/// Returns a storage error if SQLite writes fail.
pub async fn append_crdt_op(
    db: &SqliteDb,
    seq: u64,
    op_id: &str,
    payload: &[u8],
    now_ms: u64,
) -> Result<bool> {
    let existing = db
        .query(
            "SELECT seq FROM _norn_session_crdt_ops WHERE op_id = ?1",
            Some(vec![BindParam::Text(op_id.to_owned())]),
        )
        .await?;
    if !existing.rows.is_empty() {
        return Ok(false);
    }
    db.run(
        "INSERT INTO _norn_session_crdt_ops (seq, op_id, payload, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
        Some(vec![
            BindParam::Integer(signed(seq)),
            BindParam::Text(op_id.to_owned()),
            BindParam::Blob(payload.to_vec()),
            BindParam::Integer(signed(now_ms)),
        ]),
    )
    .await
    .context("insert CRDT op")?;
    db.run(
        "UPDATE _norn_session_meta SET seq = MAX(seq, ?1) WHERE id = 1",
        Some(vec![BindParam::Integer(signed(seq))]),
    )
    .await
    .context("update session sequence")?;
    Ok(true)
}

/// Replace the compacted CRDT snapshot and trim all ops up to `compacted_seq`.
///
/// # Errors
/// Returns a storage error if SQLite writes fail.
pub async fn compact_crdt_snapshot(
    db: &SqliteDb,
    snapshot: &[u8],
    compacted_seq: u64,
) -> Result<()> {
    db.run(
        "INSERT INTO _norn_session_crdt_snapshot (id, snapshot, compacted_seq) VALUES (1, ?1, ?2)
         ON CONFLICT (id) DO UPDATE SET snapshot = excluded.snapshot, compacted_seq = excluded.compacted_seq",
        Some(vec![
            BindParam::Blob(snapshot.to_vec()),
            BindParam::Integer(signed(compacted_seq)),
        ]),
    )
    .await
    .context("upsert CRDT snapshot")?;
    db.run(
        "DELETE FROM _norn_session_crdt_ops WHERE seq <= ?1",
        Some(vec![BindParam::Integer(signed(compacted_seq))]),
    )
    .await
    .context("trim compacted CRDT ops")?;
    Ok(())
}

/// Persist the latest semantic checkpoint revision and canonical digest.
///
/// # Errors
/// Returns a storage error if the update fails.
pub async fn record_checkpoint(db: &SqliteDb, revision: u64, digest: &str) -> Result<()> {
    db.run(
        "UPDATE _norn_session_meta SET checkpoint_rev = ?1, checkpoint_digest = ?2 WHERE id = 1",
        Some(vec![
            BindParam::Integer(signed(revision)),
            BindParam::Text(digest.to_owned()),
        ]),
    )
    .await
    .context("record session checkpoint")?;
    Ok(())
}

/// Persist the session administrative lock flag.
///
/// # Errors
/// Returns a storage error if the update fails.
pub async fn set_locked(db: &SqliteDb, locked: bool) -> Result<()> {
    db.run(
        "UPDATE _norn_session_meta SET locked = ?1 WHERE id = 1",
        Some(vec![BindParam::Integer(i64::from(locked))]),
    )
    .await
    .context("set session locked state")?;
    Ok(())
}

/// Persist a live principal revocation until `expires_at_ms`.
///
/// # Errors
/// Returns a storage error if the upsert fails.
pub async fn record_revocation(
    db: &SqliteDb,
    principal: &str,
    reason: &str,
    revoked_at_ms: u64,
    expires_at_ms: u64,
) -> Result<()> {
    db.run(
        "INSERT INTO _norn_session_revocations (principal, reason, revoked_at_ms, expires_at_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (principal) DO UPDATE SET reason = excluded.reason, revoked_at_ms = excluded.revoked_at_ms, expires_at_ms = excluded.expires_at_ms",
        Some(vec![
            BindParam::Text(principal.to_owned()),
            BindParam::Text(reason.to_owned()),
            BindParam::Integer(signed(revoked_at_ms)),
            BindParam::Integer(signed(expires_at_ms)),
        ]),
    )
    .await
    .context("record session revocation")?;
    Ok(())
}

/// Advance the durable sequence counter monotonically without regressing under concurrency.
///
/// # Errors
/// Returns a storage error if the update fails.
pub async fn advance_seq(db: &SqliteDb, seq: u64) -> Result<()> {
    db.run(
        "UPDATE _norn_session_meta SET seq = MAX(seq, ?1) WHERE id = 1",
        Some(vec![BindParam::Integer(signed(seq))]),
    )
    .await
    .context("advance session sequence")?;
    Ok(())
}

/// Return `true` if `event_key` has already been committed in the connector dedupe window.
///
/// # Errors
/// Returns a storage error if SQLite fails.
pub async fn has_connector_dedupe(db: &SqliteDb, event_key: &str) -> Result<bool> {
    let existing = db
        .query(
            "SELECT 1 FROM _norn_session_connector_dedupe WHERE event_key = ?1",
            Some(vec![BindParam::Text(event_key.to_owned())]),
        )
        .await?;
    Ok(!existing.rows.is_empty())
}

/// Record a connector dedupe event key, returning `true` if newly seen or `false` if duplicate.
/// Prunes oldest keys beyond [`MAX_DEDUPE_ENTRIES`].
///
/// # Errors
/// Returns a storage error if SQLite fails.
pub async fn record_connector_dedupe(db: &SqliteDb, event_key: &str, now_ms: u64) -> Result<bool> {
    if has_connector_dedupe(db, event_key).await? {
        return Ok(false);
    }
    db.run(
        "INSERT OR IGNORE INTO _norn_session_connector_dedupe (event_key, seen_at_ms) VALUES (?1, ?2)",
        Some(vec![
            BindParam::Text(event_key.to_owned()),
            BindParam::Integer(signed(now_ms)),
        ]),
    )
    .await
    .context("insert connector dedupe key")?;
    let keep = i64::try_from(MAX_DEDUPE_ENTRIES).unwrap_or(4096);
    db.run(
        "DELETE FROM _norn_session_connector_dedupe WHERE event_key NOT IN (
            SELECT event_key FROM _norn_session_connector_dedupe ORDER BY seen_at_ms DESC LIMIT ?1
        )",
        Some(vec![BindParam::Integer(keep)]),
    )
    .await
    .context("prune connector dedupe table")?;
    Ok(true)
}

/// Append one entry to a resumable stream session, pruning beyond [`MAX_STREAM_BUFFER`].
///
/// # Errors
/// Returns a storage error if SQLite fails.
pub async fn append_stream_entry(
    db: &SqliteDb,
    seq: u64,
    event_id: &str,
    payload: &[u8],
    now_ms: u64,
) -> Result<bool> {
    let existing = db
        .query(
            "SELECT seq FROM _norn_session_stream WHERE event_id = ?1",
            Some(vec![BindParam::Text(event_id.to_owned())]),
        )
        .await?;
    if !existing.rows.is_empty() {
        return Ok(false);
    }
    db.run(
        "INSERT INTO _norn_session_stream (seq, event_id, payload, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
        Some(vec![
            BindParam::Integer(signed(seq)),
            BindParam::Text(event_id.to_owned()),
            BindParam::Blob(payload.to_vec()),
            BindParam::Integer(signed(now_ms)),
        ]),
    )
    .await
    .context("insert stream entry")?;
    db.run(
        "UPDATE _norn_session_meta SET seq = MAX(seq, ?1) WHERE id = 1",
        Some(vec![BindParam::Integer(signed(seq))]),
    )
    .await
    .context("advance stream sequence")?;
    let keep = i64::try_from(MAX_STREAM_BUFFER).unwrap_or(1024);
    db.run(
        "DELETE FROM _norn_session_stream WHERE seq NOT IN (
            SELECT seq FROM _norn_session_stream ORDER BY seq DESC LIMIT ?1
        )",
        Some(vec![BindParam::Integer(keep)]),
    )
    .await
    .context("prune stream replay buffer")?;
    Ok(true)
}

/// Read all retained stream entries strictly after `after_seq`, in ascending order.
///
/// # Errors
/// Returns a storage error if SQLite fails.
pub async fn stream_since(db: &SqliteDb, after_seq: u64) -> Result<Vec<StreamEntry>> {
    let rows = db
        .query(
            "SELECT seq, event_id, payload FROM _norn_session_stream WHERE seq > ?1 ORDER BY seq ASC",
            Some(vec![BindParam::Integer(signed(after_seq))]),
        )
        .await
        .context("read stream entries")?;
    let mut entries = Vec::with_capacity(rows.rows.len());
    for row in &rows.rows {
        let seq = col_u64(row.first());
        if let (Some(event_id), Some(payload)) = (col_text(row.get(1)), col_blob(row.get(2))) {
            entries.push(StreamEntry {
                seq,
                event_id,
                payload,
            });
        }
    }
    Ok(entries)
}

/// Return `true` if `idempotency_key` has already been applied to this session.
///
/// # Errors
/// Returns a storage error if SQLite fails.
pub async fn has_outbound_command(db: &SqliteDb, idempotency_key: &str) -> Result<bool> {
    let existing = db
        .query(
            "SELECT 1 FROM _norn_session_outbound_dedupe WHERE idempotency_key = ?1",
            Some(vec![BindParam::Text(idempotency_key.to_owned())]),
        )
        .await?;
    Ok(!existing.rows.is_empty())
}

/// Record a `CellActor → SessionActor` outbound idempotency key; returns `true` if newly applied.
///
/// # Errors
/// Returns a storage error if SQLite fails.
pub async fn record_outbound_command(
    db: &SqliteDb,
    idempotency_key: &str,
    command_kind: &str,
    now_ms: u64,
) -> Result<bool> {
    if has_outbound_command(db, idempotency_key).await? {
        return Ok(false);
    }
    db.run(
        "INSERT OR IGNORE INTO _norn_session_outbound_dedupe (idempotency_key, command_kind, applied_at_ms)
         VALUES (?1, ?2, ?3)",
        Some(vec![
            BindParam::Text(idempotency_key.to_owned()),
            BindParam::Text(command_kind.to_owned()),
            BindParam::Integer(signed(now_ms)),
        ]),
    )
    .await
    .context("record outbound command key")?;
    Ok(true)
}
