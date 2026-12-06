//! Authenticated persisted RFC 6962 Merkle frontier and internal nodes so
//! checkpoint opens run in O(log N) + O(delta) and transparency proofs read
//! O(log N) internal nodes instead of scanning lifetime receipts.

use transparency_sha2::Sha256;

use super::{ReceiptLog, fold_peaks};
use crate::CellError;
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::read::to_i64;

/// Authenticated Merkle frontier table: holds the <= 63 complete power-of-2
/// RFC 6962 peaks for the active open checkpoint so cold open runs in
/// O(log N) + O(delta) instead of scanning every receipt in lifetime history.
pub(crate) const MERKLE_FRONTIER_TABLE: &str = "_norn_merkle_frontier";

/// Persisted complete power-of-2 internal RFC 6962 nodes (`level >= 1`) used
/// for O(log N) inclusion and consistency proofs without loading all leaves.
pub(crate) const MERKLE_NODE_TABLE: &str = "_norn_merkle_node";

const MERKLE_FRONTIER_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_merkle_frontier" (
  "id" INTEGER NOT NULL PRIMARY KEY CHECK ("id" = 1),
  "commits" INTEGER NOT NULL,
  "receipts_root" TEXT NOT NULL,
  "peaks_json" TEXT NOT NULL,
  "mac" TEXT NOT NULL
)"#;

const MERKLE_NODE_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_merkle_node" (
  "level" INTEGER NOT NULL,
  "idx" INTEGER NOT NULL,
  "hash" BLOB NOT NULL,
  PRIMARY KEY ("level", "idx")
)"#;

/// Create the additive Merkle frontier and internal-node tables idempotently.
pub(crate) fn init_tables<E: SqlEngine>(conn: &E) -> Result<(), CellError> {
    conn.execute_batch(MERKLE_FRONTIER_DDL)?;
    conn.execute_batch(MERKLE_NODE_DDL)
}

/// Remove any persisted Merkle frontier row (called when a checkpoint drops).
pub(crate) fn drop_frontier<E: SqlEngine>(conn: &E) -> Result<(), CellError> {
    let has_table = conn
        .query_optional(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![MERKLE_FRONTIER_TABLE],
            |_| Ok(()),
        )?
        .is_some();
    if has_table {
        conn.execute(
            &format!("DELETE FROM \"{MERKLE_FRONTIER_TABLE}\""),
            params![],
        )?;
    }
    Ok(())
}

pub(super) fn load_merkle_node<E: SqlEngine>(
    conn: &E,
    level: u8,
    idx: u64,
) -> Result<Option<[u8; 32]>, CellError> {
    let row = conn.query_optional(
        &format!(
            "SELECT \"hash\" FROM \"{MERKLE_NODE_TABLE}\" WHERE \"level\" = ?1 AND \"idx\" = ?2"
        ),
        params![i64::from(level), to_i64(idx, "merkle node index")?],
        |row| row.get_ref(0).cloned(),
    )?;
    let Some(SqlValue::Blob(bytes)) = row else {
        return Ok(None);
    };
    Ok(<[u8; 32]>::try_from(bytes).ok())
}

fn frontier_mac(
    key: &crate::open_checkpoint::CheckpointKey,
    cell_id: &str,
    fork_pin: Option<&crate::fork::ForkPin>,
    commits: u64,
    receipts_root: &str,
    peaks_json: &str,
) -> Result<hmac::Hmac<Sha256>, CellError> {
    use hmac::{KeyInit as _, Mac as _};
    let message = match fork_pin {
        None => norn_ir::canonical::canonical_json_of(&(
            "norn.merkle-frontier.mac/1",
            cell_id,
            commits,
            receipts_root,
            peaks_json,
        ))?,
        Some(pin) => norn_ir::canonical::canonical_json_of(&(
            "norn.merkle-frontier.fork.mac/1",
            cell_id,
            pin,
            commits,
            receipts_root,
            peaks_json,
        ))?,
    };
    let mut mac = hmac::Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .map_err(|_length| CellError::Encoding("merkle-frontier key length".to_owned()))?;
    mac.update(&message);
    Ok(mac)
}

fn encode_peaks(peaks: &[(u8, [u8; 32])]) -> Result<String, CellError> {
    let encoded: Vec<(u8, String)> = peaks
        .iter()
        .map(|(level, hash)| (*level, crate::open_checkpoint::root_hex(hash)))
        .collect();
    serde_json::to_string(&encoded).map_err(CellError::Json)
}

fn decode_peaks(text: &str) -> Option<Vec<(u8, [u8; 32])>> {
    let entries: Vec<(u8, String)> = serde_json::from_str(text).ok()?;
    let mut out = Vec::with_capacity(entries.len());
    for (level, hex_hash) in entries {
        let bytes = crate::open_checkpoint::decode_hex_bytes(&hex_hash)?;
        let digest: [u8; 32] = bytes.try_into().ok()?;
        out.push((level, digest));
    }
    Some(out)
}

/// Persist the authenticated Merkle frontier and newly completed internal
/// nodes for `commits` alongside an open checkpoint.
pub(crate) fn persist_frontier<E: SqlEngine>(
    conn: &E,
    commits: u64,
    receipts_root: &str,
    log: &ReceiptLog,
) -> Result<(), CellError> {
    use hmac::Mac as _;
    let (Some(key), Some(cell_id)) = (conn.checkpoint_key(), crate::cell_identity::read(conn)?)
    else {
        return Ok(());
    };
    if log.len() < commits {
        return Ok(());
    }
    let peaks_owned: Vec<(u8, [u8; 32])>;
    let peaks: &[(u8, [u8; 32])] = if log.len() == commits {
        log.peaks()
    } else {
        peaks_owned = prefix_peaks_from_log(log, commits);
        &peaks_owned
    };
    if crate::open_checkpoint::root_hex(&fold_peaks(peaks)) != receipts_root {
        return Ok(());
    }
    let peaks_json = encode_peaks(peaks)?;
    let fork_pin = crate::fork::read_pin_unvalidated_state(conn)?;
    let tag = crate::open_checkpoint::root_hex(
        &frontier_mac(
            &key,
            cell_id.as_str(),
            fork_pin.as_ref(),
            commits,
            receipts_root,
            &peaks_json,
        )?
        .finalize()
        .into_bytes(),
    );
    let prev_commits = existing_frontier_commits(conn)?;
    conn.execute(
        &format!(
            "INSERT INTO \"{MERKLE_FRONTIER_TABLE}\" (\"id\", \"commits\", \"receipts_root\", \"peaks_json\", \"mac\") \
             VALUES (1, ?1, ?2, ?3, ?4) \
             ON CONFLICT (\"id\") DO UPDATE SET \"commits\" = excluded.\"commits\", \
             \"receipts_root\" = excluded.\"receipts_root\", \"peaks_json\" = excluded.\"peaks_json\", \
             \"mac\" = excluded.\"mac\""
        ),
        params![
            to_i64(commits, "merkle frontier commits")?,
            receipts_root,
            peaks_json,
            tag,
        ],
    )?;
    for (&(level, idx), hash) in log.internal_nodes() {
        let Some(span) = 1_u64.checked_shl(u32::from(level)) else {
            continue;
        };
        let Some(end) = idx.checked_add(1).and_then(|n| n.checked_mul(span)) else {
            continue;
        };
        if end > commits || prev_commits.is_some_and(|prev| end <= prev) {
            continue;
        }
        conn.execute(
            &format!(
                "INSERT OR REPLACE INTO \"{MERKLE_NODE_TABLE}\" (\"level\", \"idx\", \"hash\") \
                 VALUES (?1, ?2, ?3)"
            ),
            &[
                SqlValue::Integer(i64::from(level)),
                SqlValue::Integer(to_i64(idx, "merkle node index")?),
                SqlValue::Blob(hash.to_vec()),
            ],
        )?;
    }
    Ok(())
}

fn prefix_peaks_from_log(log: &ReceiptLog, commits: u64) -> Vec<(u8, [u8; 32])> {
    let mut peaks = Vec::new();
    let mut offset = 0_u64;
    let mut remaining = commits;
    while remaining > 0 {
        let level = u8::try_from(63_u32.saturating_sub(remaining.leading_zeros())).unwrap_or(0);
        let span = 1_u64 << u32::from(level);
        if let Some(hash) = log.subtree_hash_in_memory(offset, offset.saturating_add(span)) {
            peaks.push((level, hash));
        } else {
            return Vec::new();
        }
        offset = offset.saturating_add(span);
        remaining = remaining.saturating_sub(span);
    }
    peaks
}

fn existing_frontier_commits<E: SqlEngine>(conn: &E) -> Result<Option<u64>, CellError> {
    let row = conn.query_optional(
        &format!(
            "SELECT CASE WHEN typeof(\"commits\") = 'integer' AND \"commits\" >= 0 THEN \"commits\" ELSE -1 END \
             FROM \"{MERKLE_FRONTIER_TABLE}\" WHERE \"id\" = 1"
        ),
        params![],
        |row| row.get::<i64>(0),
    )?;
    Ok(row.and_then(|v| u64::try_from(v).ok()))
}

pub(super) fn load_authentic_frontier<E: SqlEngine>(
    conn: &E,
    checkpoint: &crate::open_checkpoint::OpenCheckpoint,
) -> Result<Option<ReceiptLog>, CellError> {
    use hmac::Mac as _;
    let (Some(key), Some(cell_id)) = (conn.checkpoint_key(), crate::cell_identity::read(conn)?)
    else {
        return Ok(None);
    };
    let Some(row) = conn
        .query(
            &format!(
                "SELECT \
                 CASE WHEN typeof(f.\"commits\") = 'integer' AND f.\"commits\" >= 0 THEN f.\"commits\" ELSE -1 END, \
                 CASE WHEN typeof(f.\"receipts_root\") = 'text' THEN CAST(f.\"receipts_root\" AS BLOB) ELSE NULL END, \
                 CASE WHEN typeof(f.\"peaks_json\") = 'text' THEN CAST(f.\"peaks_json\" AS BLOB) ELSE NULL END, \
                 CASE WHEN typeof(f.\"mac\") = 'text' THEN CAST(f.\"mac\" AS BLOB) ELSE NULL END \
                 FROM \"{MERKLE_FRONTIER_TABLE}\" AS f WHERE f.\"id\" = 1"
            ),
            params![],
        )?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let row = SqlRow(row);
    let Ok(commits_i64) = row.get::<i64>(0) else {
        return Ok(None);
    };
    let Ok(commits) = u64::try_from(commits_i64) else {
        return Ok(None);
    };
    let blob_str = |index: usize| -> Option<String> {
        match row.get_ref(index).ok()? {
            SqlValue::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
            SqlValue::Text(text) => Some(text.clone()),
            SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) => None,
        }
    };
    let (Some(receipts_root), Some(peaks_json), Some(mac_hex)) =
        (blob_str(1), blob_str(2), blob_str(3))
    else {
        return Ok(None);
    };
    if commits != checkpoint.head.commits || receipts_root != checkpoint.receipts_root {
        return Ok(None);
    }
    let Some(tag_bytes) = crate::open_checkpoint::decode_hex_bytes(&mac_hex) else {
        return Ok(None);
    };
    let Ok(tag): Result<[u8; 32], _> = tag_bytes.try_into() else {
        return Ok(None);
    };
    let fork_pin = crate::fork::read_pin_unvalidated_state(conn)?;
    let verified = frontier_mac(
        &key,
        cell_id.as_str(),
        fork_pin.as_ref(),
        commits,
        &receipts_root,
        &peaks_json,
    )
    .is_ok_and(|mac| mac.verify_slice(&tag).is_ok());
    if !verified {
        return Ok(None);
    }
    let Some(peaks) = decode_peaks(&peaks_json) else {
        return Ok(None);
    };
    let Some(log) = ReceiptLog::from_frontier(commits, peaks) else {
        return Ok(None);
    };
    if crate::open_checkpoint::root_hex(log.root().as_bytes()) != checkpoint.receipts_root {
        return Ok(None);
    }
    Ok(Some(log))
}
