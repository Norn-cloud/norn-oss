//! RFC 6962 commitments to canonical committed receipt digests.
//!
//! Uses a <= 2 KiB 64-level complete-subtree Merkle frontier in RAM (`O(1)` memory)
//! paired with persisted subtree nodes in `_norn_merkle_node` for `O(log N)` root,
//! inclusion proof, and consistency proof computation.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use transparency_sha2::{Digest as _, Sha256};

use crate::{
    CellError, HostStore,
    engine::{SqlEngine, SqlRow, params, params_ref},
    read::to_i64,
    system::{MERKLE_NODE, RECEIPT},
};

const MAX_TREE_SIZE: u64 = 1_u64 << 63;

/// Invalid checkpoint, proof encoding, or proof verification.
#[derive(Debug, thiserror::Error)]
#[error("invalid transparency proof or checkpoint")]
pub struct ProofError;

macro_rules! proof_wrapper {
    ($name:ident, $inner:ident, $max_hashes:expr) => {
        #[derive(Clone, Debug)]
        pub struct $name(ct_merkle::$inner<Sha256>);

        impl $name {
            /// Decode concatenated SHA-256 hashes.
            pub fn try_from_bytes(bytes: Vec<u8>) -> Result<Self, ProofError> {
                if bytes.len() > $max_hashes * 32 {
                    return Err(ProofError);
                }
                ct_merkle::$inner::try_from_bytes(bytes)
                    .map(Self)
                    .map_err(|_err| ProofError)
            }

            #[must_use]
            pub fn as_bytes(&self) -> &[u8] {
                self.0.as_bytes()
            }
        }
    };
}

proof_wrapper!(InclusionProof, InclusionProof, 63);
proof_wrapper!(ConsistencyProof, ConsistencyProof, 64);

/// RFC 6962 tree root and size with checked proof verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint(ct_merkle::RootHash<Sha256>);

impl Checkpoint {
    #[must_use]
    pub fn new(digest: [u8; 32], num_leaves: u64) -> Self {
        Self(ct_merkle::RootHash::new(digest.into(), num_leaves))
    }

    #[must_use]
    pub fn num_leaves(&self) -> u64 {
        self.0.num_leaves()
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Verify inclusion of a canonical receipt digest at a zero-based index.
    pub fn verify_inclusion<T: AsRef<[u8]>>(
        &self,
        value: &T,
        index: u64,
        proof: &InclusionProof,
    ) -> Result<(), ProofError> {
        let size = self.num_leaves();
        if size > MAX_TREE_SIZE || index >= size {
            return Err(ProofError);
        }
        let hashes = ct_merkle::indices_for_inclusion_proof(size, index).len();
        if proof.as_bytes().len() != hashes.checked_mul(32).ok_or(ProofError)? {
            return Err(ProofError);
        }
        self.0
            .verify_inclusion(value, index, &proof.0)
            .map_err(|_err| ProofError)
    }

    /// Verify that this tree extends a retained nonempty checkpoint.
    pub fn verify_consistency(
        &self,
        old: &Self,
        proof: &ConsistencyProof,
    ) -> Result<(), ProofError> {
        let (size, old_size) = (self.num_leaves(), old.num_leaves());
        if size > MAX_TREE_SIZE || old_size == 0 || old_size > size {
            return Err(ProofError);
        }
        let hashes = ct_merkle::indices_for_consistency_proof(
            old_size,
            size.checked_sub(old_size).ok_or(ProofError)?,
        )
        .len();
        if proof.as_bytes().len() != hashes.checked_mul(32).ok_or(ProofError)? {
            return Err(ProofError);
        }
        self.0
            .verify_consistency(&old.0, &proof.0)
            .map_err(|_err| ProofError)
    }
}

const fn largest_pow2_lt(n: u64) -> u64 {
    let prev = n.saturating_sub(1);
    if prev == 0 {
        0
    } else {
        1_u64 << (63_u32.saturating_sub(prev.leading_zeros()))
    }
}

fn leaf_hash(value: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update([0_u8]);
    h.update(value.as_bytes());
    h.finalize().into()
}

fn internal_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update([1_u8]);
    h.update(left);
    h.update(right);
    h.finalize().into()
}

fn decode_digest(bytes: &[u8]) -> Result<[u8; 32], CellError> {
    if bytes.len() != 32 {
        return Err(CellError::Encoding(
            "merkle node digest must be 32 bytes".to_owned(),
        ));
    }
    let mut out = [0_u8; 32];
    out.copy_from_slice(bytes);
    Ok(out)
}

/// Compact `O(log N)` RFC 6962 Merkle frontier (at most 64 subtree peaks = <= 2 KiB RAM).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReceiptLog {
    num_leaves: u64,
    peaks: Vec<(u8, [u8; 32])>,
}

impl ReceiptLog {
    pub(crate) const fn new() -> Self {
        Self {
            num_leaves: 0,
            peaks: Vec::new(),
        }
    }

    pub(crate) fn from_peaks(num_leaves: u64, peaks: Vec<(u8, [u8; 32])>) -> Option<Self> {
        let mut expected_sum = 0_u64;
        let mut prev_h: Option<u8> = None;
        for &(h, _) in &peaks {
            if h >= 63 || prev_h.is_some_and(|p| h >= p) {
                return None;
            }
            let span = 1_u64.checked_shl(u32::from(h))?;
            expected_sum = expected_sum.checked_add(span)?;
            prev_h = Some(h);
        }
        (expected_sum == num_leaves).then_some(Self { num_leaves, peaks })
    }

    pub(crate) const fn len(&self) -> u64 {
        self.num_leaves
    }

    pub(crate) fn peaks(&self) -> &[(u8, [u8; 32])] {
        &self.peaks
    }

    pub(crate) fn push(&mut self, value: &str) {
        let mut hash = leaf_hash(value);
        let mut level = 0_u8;
        while let Some(&(top_level, left)) = self.peaks.last() {
            if top_level != level {
                break;
            }
            self.peaks.pop();
            hash = internal_hash(&left, &hash);
            level = level.saturating_add(1);
        }
        self.peaks.push((level, hash));
        self.num_leaves = self.num_leaves.saturating_add(1);
    }

    pub(crate) fn root_digest(&self) -> [u8; 32] {
        let mut iter = self.peaks.iter().rev();
        let Some(&(_, mut acc)) = iter.next() else {
            return Sha256::digest(b"").into();
        };
        for &(_, left) in iter {
            acc = internal_hash(&left, &acc);
        }
        acc
    }

    pub(crate) fn root(&self) -> ct_merkle::RootHash<Sha256> {
        ct_merkle::RootHash::new(self.root_digest().into(), self.num_leaves)
    }
}

fn read_node<E: SqlEngine>(conn: &E, level: u8, idx: u64) -> Result<Option<[u8; 32]>, CellError> {
    let idx_sql = to_i64(idx, "merkle node index")?;
    conn.query_optional_ref(
        &format!("SELECT \"hash\" FROM \"{MERKLE_NODE}\" WHERE \"level\"=?1 AND \"idx\"=?2"),
        params_ref![i64::from(level), idx_sql],
        |r| {
            let blob: Vec<u8> = r.get(0)?;
            decode_digest(&blob)
        },
    )
}

fn insert_node<E: SqlEngine>(
    conn: &E,
    level: u8,
    idx: u64,
    hash: &[u8; 32],
) -> Result<(), CellError> {
    let idx_sql = to_i64(idx, "merkle node index")?;
    conn.execute_ref(
        &format!("INSERT OR REPLACE INTO \"{MERKLE_NODE}\" (\"level\",\"idx\",\"hash\") VALUES (?1,?2,?3)"),
        params_ref![i64::from(level), idx_sql, hash.as_slice()],
    )
}

/// Persist the new leaf and any newly completed parent subtree nodes for `commit_seq`
/// inside the commit transaction (`O(1)` amortized SQLite writes).
pub(crate) fn persist_leaf_nodes<E: SqlEngine>(
    conn: &E,
    commit_seq: u64,
    receipt_hash: &str,
) -> Result<(), CellError> {
    let Some(mut idx) = commit_seq.checked_sub(1) else {
        return Ok(());
    };
    let mut hash = leaf_hash(receipt_hash);
    let mut level = 0_u8;
    insert_node(conn, level, idx, &hash)?;
    while idx & 1 == 1 {
        let left_idx = idx.saturating_sub(1);
        let Some(left) = read_node(conn, level, left_idx)? else {
            // Legacy DB before `_norn_merkle_node` existed; backfill will populate on demand.
            break;
        };
        hash = internal_hash(&left, &hash);
        level = level.saturating_add(1);
        idx >>= 1;
        insert_node(conn, level, idx, &hash)?;
    }
    Ok(())
}

/// Ensure `_norn_merkle_node` has all nodes through `num_leaves` (backfills legacy stores).
fn ensure_merkle_nodes<E: SqlEngine>(conn: &E, num_leaves: u64) -> Result<(), CellError> {
    if num_leaves == 0 {
        return Ok(());
    }
    let last_idx = num_leaves.saturating_sub(1);
    if read_node(conn, 0, last_idx)?.is_some() && read_node(conn, 0, 0)?.is_some() {
        return Ok(());
    }
    // Backfill from `_norn_receipt` in pages.
    let mut frontier: Vec<(u8, u64, [u8; 32])> = Vec::with_capacity(64);
    let mut after = 0_i64;
    let mut leaf_idx = 0_u64;
    loop {
        let rows = conn.query_ref(
            &format!("SELECT \"commit_seq\", \"receipt_hash\" FROM \"{RECEIPT}\" WHERE \"commit_seq\" > ?1 ORDER BY \"commit_seq\" LIMIT 256"),
            params_ref![after],
        )?;
        if rows.is_empty() {
            break;
        }
        for raw in rows {
            let row = SqlRow(raw);
            after = row.get(0)?;
            let rh: String = row.get(1)?;
            let mut hash = leaf_hash(&rh);
            let mut level = 0_u8;
            let mut idx = leaf_idx;
            insert_node(conn, level, idx, &hash)?;
            while let Some(&(top_level, _, left)) = frontier.last() {
                if top_level != level {
                    break;
                }
                frontier.pop();
                hash = internal_hash(&left, &hash);
                level = level.saturating_add(1);
                idx >>= 1;
                insert_node(conn, level, idx, &hash)?;
            }
            frontier.push((level, idx, hash));
            leaf_idx = leaf_idx.saturating_add(1);
        }
    }
    Ok(())
}

/// Compute RFC 6962 `MTH(leaves[start..end])` in `O(log N)` node lookups from `_norn_merkle_node`.
fn range_hash_from_nodes<E: SqlEngine>(
    conn: &E,
    start: u64,
    end: u64,
) -> Result<[u8; 32], CellError> {
    if start >= end {
        return Ok(Sha256::digest(b"").into());
    }
    let mut blocks: Vec<[u8; 32]> = Vec::new();
    let mut cur = start;
    while cur < end {
        let rem = end.saturating_sub(cur);
        let max_by_align = if cur == 0 {
            62_u32
        } else {
            cur.trailing_zeros().min(62)
        };
        let max_by_rem = 63_u32.saturating_sub(rem.leading_zeros());
        let h_u32 = max_by_align.min(max_by_rem);
        let level = u8::try_from(h_u32).map_err(|_err| CellError::OutOfRange("merkle height"))?;
        let span = 1_u64 << h_u32;
        let idx = cur >> h_u32;
        let digest =
            read_node(conn, level, idx)?.ok_or(CellError::OutOfRange("merkle node missing"))?;
        blocks.push(digest);
        cur = cur.saturating_add(span);
    }
    let mut iter = blocks.into_iter().rev();
    let mut acc = iter.next().ok_or(CellError::OutOfRange("merkle range"))?;
    for left in iter {
        acc = internal_hash(&left, &acc);
    }
    Ok(acc)
}

fn rfc6962_path_from_nodes<E: SqlEngine>(
    conn: &E,
    m: u64,
    offset: u64,
    n: u64,
    complete: Option<bool>,
    out: &mut Vec<u8>,
) -> Result<(), CellError> {
    if let Some(c) = complete {
        if m == n {
            if !c {
                out.extend_from_slice(&range_hash_from_nodes(
                    conn,
                    offset,
                    offset.saturating_add(n),
                )?);
            }
            return Ok(());
        }
    } else if n <= 1 {
        return Ok(());
    }
    let k = largest_pow2_lt(n);
    let go_left = if complete.is_some() { m <= k } else { m < k };
    if go_left {
        rfc6962_path_from_nodes(conn, m, offset, k, complete, out)?;
        out.extend_from_slice(&range_hash_from_nodes(
            conn,
            offset.saturating_add(k),
            offset.saturating_add(n),
        )?);
    } else {
        rfc6962_path_from_nodes(
            conn,
            m.saturating_sub(k),
            offset.saturating_add(k),
            n.saturating_sub(k),
            complete.map(|_| false),
            out,
        )?;
        out.extend_from_slice(&range_hash_from_nodes(
            conn,
            offset,
            offset.saturating_add(k),
        )?);
    }
    Ok(())
}

/// Try loading the `O(log N)` frontier directly from `_norn_merkle_node` without scanning `_norn_receipt`.
pub(crate) fn load_frontier_fast<E: SqlEngine>(
    conn: &E,
    num_leaves: u64,
) -> Result<Option<ReceiptLog>, CellError> {
    if num_leaves == 0 {
        return Ok(Some(ReceiptLog::new()));
    }
    let mut peaks = Vec::new();
    let mut offset = 0_u64;
    let mut rem = num_leaves;
    while rem > 0 {
        let h_u32 = 63_u32.saturating_sub(rem.leading_zeros());
        let level = u8::try_from(h_u32).map_err(|_err| CellError::OutOfRange("merkle height"))?;
        let idx = offset >> h_u32;
        let Some(digest) = read_node(conn, level, idx)? else {
            return Ok(None);
        };
        peaks.push((level, digest));
        let span = 1_u64 << h_u32;
        offset = offset.saturating_add(span);
        rem = rem.saturating_sub(span);
    }
    Ok(ReceiptLog::from_peaks(num_leaves, peaks))
}

pub(crate) fn load<E: SqlEngine>(conn: &E) -> Result<ReceiptLog, CellError> {
    let count: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM \"{RECEIPT}\""),
        params![],
        |r| r.get(0),
    )?;
    let num_leaves = u64::try_from(count).map_err(|_err| CellError::OutOfRange("receipt count"))?;
    if let Some(fast) = load_frontier_fast(conn, num_leaves)? {
        return Ok(fast);
    }
    let mut log = ReceiptLog::new();
    let mut after = 0_i64;
    loop {
        let rows = conn.query_ref(
            &format!("SELECT \"commit_seq\", \"receipt_hash\" FROM \"{RECEIPT}\" WHERE \"commit_seq\" > ?1 ORDER BY \"commit_seq\" LIMIT 256"),
            params_ref![after],
        )?;
        if rows.is_empty() {
            break;
        }
        for values in rows {
            let row = SqlRow(values);
            after = row.get(0)?;
            log.push(&row.get::<String>(1)?);
        }
    }
    Ok(log)
}

/// Canonical JSON representation of a transparency checkpoint.
pub fn checkpoint_json(checkpoint: &Checkpoint) -> Result<String, CellError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Wire {
        tree_size: u64,
        root_sha256: String,
    }
    crate::codec::canonical_json(&Wire {
        tree_size: checkpoint.num_leaves(),
        root_sha256: STANDARD.encode(checkpoint.as_bytes()),
    })
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn refresh_transparency(&self) -> Result<(), CellError> {
        self.transparency.replace(load(&self.conn)?);
        Ok(())
    }

    /// Current RFC 6962 checkpoint over all committed receipt hashes.
    pub fn transparency_checkpoint(&self) -> Result<Checkpoint, CellError> {
        self.read().check_history("transparency checkpoint")?;
        if self.transparency.borrow().len() != self.read().head_commit_seq()? {
            self.refresh_transparency()?;
        }
        Ok(Checkpoint(self.transparency.borrow().root()))
    }

    /// Inclusion proof for the 0-based receipt index, or `None` if absent.
    pub fn transparency_inclusion(&self, index: u64) -> Result<Option<InclusionProof>, CellError> {
        let cp = self.transparency_checkpoint()?;
        let size = cp.num_leaves();
        if index >= size {
            return Ok(None);
        }
        ensure_merkle_nodes(&self.conn, size)?;
        let mut bytes = Vec::new();
        rfc6962_path_from_nodes(&self.conn, index, 0, size, None, &mut bytes)?;
        let proof = InclusionProof::try_from_bytes(bytes)
            .map_err(|_err| CellError::OutOfRange("transparency inclusion proof"))?;
        Ok(Some(proof))
    }

    /// Consistency proof from `old_size` to the current tree size.
    pub fn transparency_consistency(
        &self,
        old_size: u64,
    ) -> Result<Option<ConsistencyProof>, CellError> {
        let cp = self.transparency_checkpoint()?;
        let size = cp.num_leaves();
        if old_size == 0 || old_size > size {
            return Ok(None);
        }
        ensure_merkle_nodes(&self.conn, size)?;
        let mut bytes = Vec::new();
        rfc6962_path_from_nodes(&self.conn, old_size, 0, size, Some(true), &mut bytes)?;
        let proof = ConsistencyProof::try_from_bytes(bytes)
            .map_err(|_err| CellError::OutOfRange("transparency consistency proof"))?;
        Ok(Some(proof))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_subtree(leaves: &[[u8; 32]]) -> [u8; 32] {
        match leaves {
            [] => Sha256::digest(b"").into(),
            [only] => *only,
            _ => {
                let split =
                    usize::try_from(largest_pow2_lt(u64::try_from(leaves.len()).unwrap_or(0)))
                        .unwrap_or(0);
                let (l, r) = leaves.split_at(split);
                internal_hash(&reference_subtree(l), &reference_subtree(r))
            }
        }
    }

    #[test]
    fn merkle_frontier_matches_rfc6962_reference_across_sizes() {
        let mut frontier = ReceiptLog::new();
        let mut leaves = Vec::new();
        assert_eq!(frontier.root_digest(), reference_subtree(&leaves));
        for i in 1_u64..=65 {
            let val = format!("receipt-{i:04}");
            frontier.push(&val);
            leaves.push(leaf_hash(&val));
            let expected = reference_subtree(&leaves);
            assert_eq!(frontier.len(), i);
            assert!(frontier.peaks().len() <= 64);
            assert_eq!(frontier.root_digest(), expected);
            let round_trip = ReceiptLog::from_peaks(frontier.len(), frontier.peaks().to_vec());
            assert_eq!(
                round_trip.as_ref().map(ReceiptLog::root_digest),
                Some(expected)
            );
        }
        // Invalid peak heights are rejected.
        assert!(ReceiptLog::from_peaks(2, vec![(0, [0; 32]), (0, [0; 32])]).is_none());
    }
}
