//! Hibernatable actor-local `SQLite` persistence for `SessionActor`, running
//! over any [`ActorSql`] backend (Rivet, native `NativeEngine`, Cloudflare DO,
//! or Turso/LibSQL).

use std::collections::BTreeMap;

use anyhow::{Context as _, Result};
use norn_cell::engine::SqlValue;

use crate::runtime::ActorSql;
use crate::sql::{col_blob, col_i64, col_text, col_u64, signed};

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

/// Ensure all `_norn_session_*` tables exist and initialize the metadata row for `address`.
pub async fn ensure_schema(sql: &dyn ActorSql, address: &str) -> Result<()> {
    sql.exec_batch(SCHEMA)
        .await
        .context("initialize session actor schema")?;
    let _rows = sql
        .execute(
            "INSERT OR IGNORE INTO _norn_session_meta (id, address) VALUES (1, ?1)",
            &[SqlValue::Text(address.to_owned())],
        )
        .await
        .context("seed session metadata row")?;
    Ok(())
}

/// Hydrate durable state from `SQLite` on actor wake, pruning expired revocations as of `now_ms`.
pub async fn hydrate(sql: &dyn ActorSql, now_ms: u64) -> Result<HydratedSession> {
    let mut out = HydratedSession::default();
    let meta = sql
        .query(
            "SELECT locked, seq, checkpoint_rev, checkpoint_digest FROM _norn_session_meta WHERE id = 1",
            &[],
        )
        .await
        .context("read session meta")?;
    if let Some(row) = meta.first() {
        out.locked = col_i64(row.first()).unwrap_or(0) != 0;
        out.seq = col_u64(row.get(1));
        out.checkpoint_rev = col_u64(row.get(2));
        out.checkpoint_digest = col_text(row.get(3)).unwrap_or_default();
    }

    let snap = sql
        .query(
            "SELECT snapshot FROM _norn_session_crdt_snapshot WHERE id = 1",
            &[],
        )
        .await
        .context("read CRDT snapshot")?;
    if let Some(row) = snap.first() {
        out.crdt_snapshot = col_blob(row.first());
    }

    let ops = sql
        .query(
            "SELECT seq, payload FROM _norn_session_crdt_ops ORDER BY seq ASC",
            &[],
        )
        .await
        .context("read CRDT op log")?;
    for row in &ops {
        let seq = col_u64(row.first());
        if let Some(payload) = col_blob(row.get(1)) {
            out.crdt_ops.push((seq, payload));
        }
    }

    let _pruned = sql
        .execute(
            "DELETE FROM _norn_session_revocations WHERE expires_at_ms <= ?1",
            &[SqlValue::Integer(signed(now_ms))],
        )
        .await
        .context("prune expired session revocations")?;

    let revocations = sql
        .query(
            "SELECT principal, reason, revoked_at_ms, expires_at_ms FROM _norn_session_revocations",
            &[],
        )
        .await
        .context("read session revocations")?;
    for row in &revocations {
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
pub async fn append_crdt_op(
    sql: &dyn ActorSql,
    seq: u64,
    op_id: &str,
    payload: &[u8],
    now_ms: u64,
) -> Result<bool> {
    let existing = sql
        .query(
            "SELECT seq FROM _norn_session_crdt_ops WHERE op_id = ?1",
            &[SqlValue::Text(op_id.to_owned())],
        )
        .await?;
    if !existing.is_empty() {
        return Ok(false);
    }
    let _inserted = sql
        .execute(
            "INSERT INTO _norn_session_crdt_ops (seq, op_id, payload, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            &[
                SqlValue::Integer(signed(seq)),
                SqlValue::Text(op_id.to_owned()),
                SqlValue::Blob(payload.to_vec()),
                SqlValue::Integer(signed(now_ms)),
            ],
        )
        .await
        .context("insert CRDT op")?;
    let _updated = sql
        .execute(
            "UPDATE _norn_session_meta SET seq = MAX(seq, ?1) WHERE id = 1",
            &[SqlValue::Integer(signed(seq))],
        )
        .await
        .context("update session sequence")?;
    Ok(true)
}

/// Replace the compacted CRDT snapshot and trim all ops up to `compacted_seq`.
pub async fn compact_crdt_snapshot(
    sql: &dyn ActorSql,
    snapshot: &[u8],
    compacted_seq: u64,
) -> Result<()> {
    let _upserted = sql
        .execute(
            "INSERT INTO _norn_session_crdt_snapshot (id, snapshot, compacted_seq) VALUES (1, ?1, ?2)
             ON CONFLICT (id) DO UPDATE SET snapshot = excluded.snapshot, compacted_seq = excluded.compacted_seq",
            &[
                SqlValue::Blob(snapshot.to_vec()),
                SqlValue::Integer(signed(compacted_seq)),
            ],
        )
        .await
        .context("upsert CRDT snapshot")?;
    let _trimmed = sql
        .execute(
            "DELETE FROM _norn_session_crdt_ops WHERE seq <= ?1",
            &[SqlValue::Integer(signed(compacted_seq))],
        )
        .await
        .context("trim compacted CRDT ops")?;
    Ok(())
}

/// Persist the latest semantic checkpoint revision and canonical digest.
pub async fn record_checkpoint(sql: &dyn ActorSql, revision: u64, digest: &str) -> Result<()> {
    let _updated = sql
        .execute(
            "UPDATE _norn_session_meta SET checkpoint_rev = ?1, checkpoint_digest = ?2 WHERE id = 1",
            &[
                SqlValue::Integer(signed(revision)),
                SqlValue::Text(digest.to_owned()),
            ],
        )
        .await
        .context("record session checkpoint")?;
    Ok(())
}

/// Persist the session administrative lock flag.
pub async fn set_locked(sql: &dyn ActorSql, locked: bool) -> Result<()> {
    let _updated = sql
        .execute(
            "UPDATE _norn_session_meta SET locked = ?1 WHERE id = 1",
            &[SqlValue::Integer(i64::from(locked))],
        )
        .await
        .context("set session locked state")?;
    Ok(())
}

/// Persist a live principal revocation until `expires_at_ms`.
pub async fn record_revocation(
    sql: &dyn ActorSql,
    principal: &str,
    reason: &str,
    revoked_at_ms: u64,
    expires_at_ms: u64,
) -> Result<()> {
    let _upserted = sql
        .execute(
            "INSERT INTO _norn_session_revocations (principal, reason, revoked_at_ms, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (principal) DO UPDATE SET reason = excluded.reason, revoked_at_ms = excluded.revoked_at_ms, expires_at_ms = excluded.expires_at_ms",
            &[
                SqlValue::Text(principal.to_owned()),
                SqlValue::Text(reason.to_owned()),
                SqlValue::Integer(signed(revoked_at_ms)),
                SqlValue::Integer(signed(expires_at_ms)),
            ],
        )
        .await
        .context("record session revocation")?;
    Ok(())
}

/// Advance the durable sequence counter monotonically without regressing under concurrency.
pub async fn advance_seq(sql: &dyn ActorSql, seq: u64) -> Result<()> {
    let _updated = sql
        .execute(
            "UPDATE _norn_session_meta SET seq = MAX(seq, ?1) WHERE id = 1",
            &[SqlValue::Integer(signed(seq))],
        )
        .await
        .context("advance session sequence")?;
    Ok(())
}

/// Return `true` if `event_key` has already been committed in the connector dedupe window.
pub async fn has_connector_dedupe(sql: &dyn ActorSql, event_key: &str) -> Result<bool> {
    let existing = sql
        .query(
            "SELECT 1 FROM _norn_session_connector_dedupe WHERE event_key = ?1",
            &[SqlValue::Text(event_key.to_owned())],
        )
        .await?;
    Ok(!existing.is_empty())
}

/// Record a connector dedupe event key, returning `true` if newly seen or `false` if duplicate.
pub async fn record_connector_dedupe(
    sql: &dyn ActorSql,
    event_key: &str,
    now_ms: u64,
) -> Result<bool> {
    if has_connector_dedupe(sql, event_key).await? {
        return Ok(false);
    }
    let _inserted = sql
        .execute(
            "INSERT OR IGNORE INTO _norn_session_connector_dedupe (event_key, seen_at_ms) VALUES (?1, ?2)",
            &[
                SqlValue::Text(event_key.to_owned()),
                SqlValue::Integer(signed(now_ms)),
            ],
        )
        .await
        .context("insert connector dedupe key")?;
    let keep = i64::try_from(MAX_DEDUPE_ENTRIES).unwrap_or(4096);
    let _pruned = sql
        .execute(
            "DELETE FROM _norn_session_connector_dedupe WHERE event_key NOT IN (
                SELECT event_key FROM _norn_session_connector_dedupe ORDER BY seen_at_ms DESC LIMIT ?1
            )",
            &[SqlValue::Integer(keep)],
        )
        .await
        .context("prune connector dedupe table")?;
    Ok(true)
}

/// Append one entry to a resumable stream session, pruning beyond [`MAX_STREAM_BUFFER`].
pub async fn append_stream_entry(
    sql: &dyn ActorSql,
    seq: u64,
    event_id: &str,
    payload: &[u8],
    now_ms: u64,
) -> Result<bool> {
    let existing = sql
        .query(
            "SELECT seq FROM _norn_session_stream WHERE event_id = ?1",
            &[SqlValue::Text(event_id.to_owned())],
        )
        .await?;
    if !existing.is_empty() {
        return Ok(false);
    }
    let _inserted = sql
        .execute(
            "INSERT INTO _norn_session_stream (seq, event_id, payload, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            &[
                SqlValue::Integer(signed(seq)),
                SqlValue::Text(event_id.to_owned()),
                SqlValue::Blob(payload.to_vec()),
                SqlValue::Integer(signed(now_ms)),
            ],
        )
        .await
        .context("insert stream entry")?;
    let _updated = sql
        .execute(
            "UPDATE _norn_session_meta SET seq = MAX(seq, ?1) WHERE id = 1",
            &[SqlValue::Integer(signed(seq))],
        )
        .await
        .context("advance stream sequence")?;
    let keep = i64::try_from(MAX_STREAM_BUFFER).unwrap_or(1024);
    let _pruned = sql
        .execute(
            "DELETE FROM _norn_session_stream WHERE seq NOT IN (
                SELECT seq FROM _norn_session_stream ORDER BY seq DESC LIMIT ?1
            )",
            &[SqlValue::Integer(keep)],
        )
        .await
        .context("prune stream replay buffer")?;
    Ok(true)
}

/// Read all retained stream entries strictly after `after_seq`, in ascending order.
pub async fn stream_since(sql: &dyn ActorSql, after_seq: u64) -> Result<Vec<StreamEntry>> {
    let rows = sql
        .query(
            "SELECT seq, event_id, payload FROM _norn_session_stream WHERE seq > ?1 ORDER BY seq ASC",
            &[SqlValue::Integer(signed(after_seq))],
        )
        .await
        .context("read stream entries")?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in &rows {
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
pub async fn has_outbound_command(sql: &dyn ActorSql, idempotency_key: &str) -> Result<bool> {
    let existing = sql
        .query(
            "SELECT 1 FROM _norn_session_outbound_dedupe WHERE idempotency_key = ?1",
            &[SqlValue::Text(idempotency_key.to_owned())],
        )
        .await?;
    Ok(!existing.is_empty())
}

/// Record a `CellActor -> SessionActor` outbound idempotency key; returns `true` if newly applied.
pub async fn record_outbound_command(
    sql: &dyn ActorSql,
    idempotency_key: &str,
    command_kind: &str,
    now_ms: u64,
) -> Result<bool> {
    if has_outbound_command(sql, idempotency_key).await? {
        return Ok(false);
    }
    let _inserted = sql
        .execute(
            "INSERT OR IGNORE INTO _norn_session_outbound_dedupe (idempotency_key, command_kind, applied_at_ms)
             VALUES (?1, ?2, ?3)",
            &[
                SqlValue::Text(idempotency_key.to_owned()),
                SqlValue::Text(command_kind.to_owned()),
                SqlValue::Integer(signed(now_ms)),
            ],
        )
        .await
        .context("record outbound command key")?;
    Ok(true)
}
