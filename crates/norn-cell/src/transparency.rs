//! RFC 6962 commitments to canonical committed receipt digests.
//!
//! A retained root detects later forks and truncation. These unsigned local
//! checkpoints cannot detect a complete pre-anchor rewrite or isolated-view
//! equivocation. Cell identity must accompany roots out of band. External
//! witnessing and a separate admission-evidence stream remain future work.

mod frontier;

use std::collections::HashMap;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use transparency_sha2::{Digest as _, Sha256};

pub(crate) use self::frontier::{drop_frontier, init_tables, persist_frontier};
use self::frontier::{load_authentic_frontier, load_merkle_node};
use crate::{
    CellError, CellStore,
    engine::{SqlEngine, SqlRow, params},
    read::{to_i64, to_u64},
};

const MAX_TREE_SIZE: u64 = 1_u64 << 63;

/// Invalid checkpoint, proof encoding, or proof verification.
#[derive(Debug, thiserror::Error)]
#[error("invalid transparency proof or checkpoint")]
pub struct ProofError;

/// RFC 6962 inclusion path with checked byte decoding.
#[derive(Clone, Debug)]
pub struct InclusionProof(ct_merkle::InclusionProof<Sha256>);

impl InclusionProof {
    /// Decode concatenated SHA-256 hashes.
    ///
    /// # Errors
    /// Rejects partial hashes and paths longer than 63 hashes.
    pub fn try_from_bytes(bytes: Vec<u8>) -> Result<Self, ProofError> {
        if bytes.len() > 63 * 32 {
            return Err(ProofError);
        }
        ct_merkle::InclusionProof::try_from_bytes(bytes)
            .map(Self)
            .map_err(|_invalid_proof| ProofError)
    }

    /// Concatenated SHA-256 hashes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

/// RFC 6962 consistency path with checked byte decoding.
#[derive(Clone, Debug)]
pub struct ConsistencyProof(ct_merkle::ConsistencyProof<Sha256>);

impl ConsistencyProof {
    /// Decode concatenated SHA-256 hashes.
    ///
    /// # Errors
    /// Rejects partial hashes and paths longer than 64 hashes.
    pub fn try_from_bytes(bytes: Vec<u8>) -> Result<Self, ProofError> {
        if bytes.len() > 64 * 32 {
            return Err(ProofError);
        }
        ct_merkle::ConsistencyProof::try_from_bytes(bytes)
            .map(Self)
            .map_err(|_invalid_proof| ProofError)
    }

    /// Concatenated SHA-256 hashes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

/// RFC 6962 tree root and size with checked proof verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint(ct_merkle::RootHash<Sha256>);

impl Checkpoint {
    /// Decode a retained root and size without trusting their contents.
    /// Verification validates the size before invoking the Merkle library.
    #[must_use]
    pub fn new(digest: [u8; 32], num_leaves: u64) -> Self {
        Self(ct_merkle::RootHash::new(digest.into(), num_leaves))
    }

    /// Number of committed leaves claimed by this checkpoint.
    #[must_use]
    pub fn num_leaves(&self) -> u64 {
        self.0.num_leaves()
    }

    /// SHA-256 root digest.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Verify inclusion of a canonical receipt digest at a zero-based index.
    ///
    /// # Errors
    /// Rejects sizes above 2^63, absent indices, malformed paths and root mismatches.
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
            .map_err(|_invalid_proof| ProofError)
    }

    /// Verify that this tree extends a retained nonempty checkpoint.
    ///
    /// # Errors
    /// Rejects sizes outside 0 < old <= new <= 2^63, malformed paths and forks.
    pub fn verify_consistency(
        &self,
        old: &Self,
        proof: &ConsistencyProof,
    ) -> Result<(), ProofError> {
        let size = self.num_leaves();
        let old_size = old.num_leaves();
        if size > MAX_TREE_SIZE || old_size == 0 || old_size > size {
            return Err(ProofError);
        }
        let additions = size.checked_sub(old_size).ok_or(ProofError)?;
        let hashes = ct_merkle::indices_for_consistency_proof(old_size, additions).len();
        if proof.as_bytes().len() != hashes.checked_mul(32).ok_or(ProofError)? {
            return Err(ProofError);
        }
        self.0
            .verify_consistency(&old.0, &proof.0)
            .map_err(|_invalid_proof| ProofError)
    }
}

fn leaf_hash(value: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([0_u8]);
    hasher.update(value.as_bytes());
    hasher.finalize().into()
}

fn parent_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([1_u8]);
    hasher.update(left);
    hasher.update(right);
    hasher.finalize().into()
}

fn empty_hash() -> [u8; 32] {
    Sha256::digest(b"").into()
}

fn fold_peaks(peaks: &[(u8, [u8; 32])]) -> [u8; 32] {
    let Some((_, last)) = peaks.last() else {
        return empty_hash();
    };
    let mut acc = *last;
    for (_, left) in peaks.iter().rev().skip(1) {
        acc = parent_hash(left, &acc);
    }
    acc
}

const fn largest_power_of_two_less_than(n: u64) -> u64 {
    let prev = n.saturating_sub(1);
    if prev == 0 {
        0
    } else {
        1_u64 << (63_u32.saturating_sub(prev.leading_zeros()))
    }
}

/// Append-only RFC 6962 receipt log supporting both full in-memory construction
/// and O(log N) frontier-seeded checkpoint opens.
#[derive(Clone, Debug, Default)]
pub(crate) struct ReceiptLog {
    len: u64,
    frontier_base: u64,
    peaks: Vec<(u8, [u8; 32])>,
    leaves: Vec<String>,
    internal_nodes: HashMap<(u8, u64), [u8; 32]>,
}

impl ReceiptLog {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn from_frontier(commits: u64, peaks: Vec<(u8, [u8; 32])>) -> Option<Self> {
        let mut total = 0_u64;
        let mut prev_level: Option<u8> = None;
        let mut internal_nodes = HashMap::new();
        for &(level, hash) in &peaks {
            if level >= 63 || prev_level.is_some_and(|prev| level >= prev) {
                return None;
            }
            let span = 1_u64.checked_shl(u32::from(level))?;
            if level >= 1 {
                let idx = total.checked_shr(u32::from(level))?;
                internal_nodes.insert((level, idx), hash);
            }
            total = total.checked_add(span)?;
            prev_level = Some(level);
        }
        if total != commits {
            return None;
        }
        Some(Self {
            len: commits,
            frontier_base: commits,
            peaks,
            leaves: Vec::new(),
            internal_nodes,
        })
    }

    pub(crate) const fn len(&self) -> u64 {
        self.len
    }

    pub(crate) const fn frontier_base(&self) -> u64 {
        self.frontier_base
    }

    pub(crate) fn peaks(&self) -> &[(u8, [u8; 32])] {
        &self.peaks
    }

    pub(super) const fn internal_nodes(&self) -> &HashMap<(u8, u64), [u8; 32]> {
        &self.internal_nodes
    }

    pub(crate) fn get(&self, index: usize) -> Option<&String> {
        let idx_u64 = u64::try_from(index).ok()?;
        let offset = usize::try_from(idx_u64.checked_sub(self.frontier_base)?).ok()?;
        self.leaves.get(offset)
    }

    pub(crate) fn push(&mut self, value: String) {
        let mut hash = leaf_hash(&value);
        let mut level = 0_u8;
        let new_len = self.len.saturating_add(1);
        while let Some(&(top_level, top_hash)) = self.peaks.last() {
            if top_level == level {
                self.peaks.pop();
                hash = parent_hash(&top_hash, &hash);
                level = level.saturating_add(1);
                if let Some(shifted) = new_len.checked_shr(u32::from(level))
                    && let Some(idx) = shifted.checked_sub(1)
                {
                    self.internal_nodes.insert((level, idx), hash);
                }
            } else {
                break;
            }
        }
        self.peaks.push((level, hash));
        self.leaves.push(value);
        self.len = new_len;
    }

    pub(crate) fn root(&self) -> ct_merkle::RootHash<Sha256> {
        ct_merkle::RootHash::new(fold_peaks(&self.peaks).into(), self.len)
    }

    fn leaf_hash_in_memory(&self, index: u64) -> Option<[u8; 32]> {
        let idx = usize::try_from(index).ok()?;
        Some(leaf_hash(self.get(idx)?))
    }

    pub(super) fn subtree_hash_in_memory(&self, start: u64, end: u64) -> Option<[u8; 32]> {
        let size = end.checked_sub(start)?;
        if size == 0 {
            return Some(empty_hash());
        }
        if size == 1 {
            return self.leaf_hash_in_memory(start);
        }
        if size.is_power_of_two() && start.is_multiple_of(size) {
            let level = u8::try_from(size.trailing_zeros()).ok()?;
            let idx = start.checked_shr(u32::from(level))?;
            if let Some(&hash) = self.internal_nodes.get(&(level, idx)) {
                return Some(hash);
            }
        }
        let split = largest_power_of_two_less_than(size);
        let mid = start.checked_add(split)?;
        let left = self.subtree_hash_in_memory(start, mid)?;
        let right = self.subtree_hash_in_memory(mid, end)?;
        Some(parent_hash(&left, &right))
    }

    #[allow(dead_code, reason = "in-memory proof helper for RFC 6962 vector tests")]
    pub(crate) fn prove_inclusion(&self, index: usize) -> InclusionProof {
        let mut b = Vec::new();
        let idx = u64::try_from(index).unwrap_or(u64::MAX);
        let mut h = |s, e| Ok(self.subtree_hash_in_memory(s, e).unwrap_or_default());
        let _infallible = rfc6962_inclusion_path(idx, 0, self.len, &mut h, &mut b);
        InclusionProof::try_from_bytes(b)
            .unwrap_or_else(|_| InclusionProof(ct_merkle::InclusionProof::from_digests(Vec::new())))
    }

    #[allow(dead_code, reason = "in-memory proof helper for RFC 6962 vector tests")]
    pub(crate) fn prove_consistency(&self, additions: usize) -> ConsistencyProof {
        let mut b = Vec::new();
        let old = self
            .len
            .saturating_sub(u64::try_from(additions).unwrap_or(u64::MAX));
        let mut h = |s, e| Ok(self.subtree_hash_in_memory(s, e).unwrap_or_default());
        let _infallible = rfc6962_consistency_path(old, 0, self.len, true, &mut h, &mut b);
        ConsistencyProof::try_from_bytes(b).unwrap_or_else(|_| {
            ConsistencyProof(ct_merkle::ConsistencyProof::from_digests(Vec::new()))
        })
    }

    fn leaf_value_from_store<E: SqlEngine>(
        &self,
        conn: &E,
        index: u64,
    ) -> Result<Option<String>, CellError> {
        if let Ok(idx) = usize::try_from(index)
            && let Some(value) = self.get(idx)
        {
            return Ok(Some(value.clone()));
        }
        let commit_seq = index
            .checked_add(1)
            .ok_or(CellError::OutOfRange("commit_seq"))?;
        conn.query_optional(
            "SELECT \"receipt_hash\" FROM \"_norn_receipt\" WHERE \"commit_seq\" = ?1",
            params![to_i64(commit_seq, "commit_seq")?],
            |row| row.get::<String>(0),
        )
    }

    fn subtree_hash_from_store<E: SqlEngine>(
        &self,
        conn: &E,
        start: u64,
        end: u64,
        use_node_cache: bool,
    ) -> Result<[u8; 32], CellError> {
        let size = end
            .checked_sub(start)
            .ok_or(CellError::OutOfRange("merkle subtree range"))?;
        if size == 0 {
            return Ok(empty_hash());
        }
        if size == 1 {
            let value = self.leaf_value_from_store(conn, start)?.ok_or_else(|| {
                CellError::LedgerCorrupt {
                    seq: start.saturating_add(1),
                    reason: "missing receipt leaf for transparency proof".to_owned(),
                }
            })?;
            return Ok(leaf_hash(&value));
        }
        if size.is_power_of_two() && start.is_multiple_of(size) {
            let level = u8::try_from(size.trailing_zeros())
                .map_err(|_err| CellError::OutOfRange("merkle level"))?;
            let idx = start
                .checked_shr(u32::from(level))
                .ok_or(CellError::OutOfRange("merkle node index"))?;
            if let Some(&hash) = self.internal_nodes.get(&(level, idx)) {
                return Ok(hash);
            }
            if use_node_cache && let Some(hash) = load_merkle_node(conn, level, idx)? {
                return Ok(hash);
            }
        }
        let split = largest_power_of_two_less_than(size);
        let mid = start
            .checked_add(split)
            .ok_or(CellError::OutOfRange("merkle split"))?;
        let left = self.subtree_hash_from_store(conn, start, mid, use_node_cache)?;
        let right = self.subtree_hash_from_store(conn, mid, end, use_node_cache)?;
        Ok(parent_hash(&left, &right))
    }

    pub(crate) fn prove_inclusion_with_store<E: SqlEngine>(
        &self,
        conn: &E,
        index: u64,
    ) -> Result<Option<InclusionProof>, CellError> {
        if index >= self.len {
            return Ok(None);
        }
        let Some(leaf) = self.leaf_value_from_store(conn, index)? else {
            return Ok(None);
        };
        let checkpoint = Checkpoint(self.root());
        for use_node_cache in [true, false] {
            let mut bytes = Vec::new();
            rfc6962_inclusion_path(
                index,
                0,
                self.len,
                &mut |s, e| self.subtree_hash_from_store(conn, s, e, use_node_cache),
                &mut bytes,
            )?;
            if let Ok(proof) = InclusionProof::try_from_bytes(bytes)
                && checkpoint.verify_inclusion(&leaf, index, &proof).is_ok()
            {
                return Ok(Some(proof));
            }
        }
        Err(CellError::LedgerCorrupt {
            seq: index.saturating_add(1),
            reason: "transparency inclusion proof failed self-verification".to_owned(),
        })
    }

    pub(crate) fn prove_consistency_with_store<E: SqlEngine>(
        &self,
        conn: &E,
        old_size: u64,
    ) -> Result<Option<ConsistencyProof>, CellError> {
        if old_size == 0 || old_size > self.len {
            return Ok(None);
        }
        let checkpoint = Checkpoint(self.root());
        for use_node_cache in [true, false] {
            let old_root = self.subtree_hash_from_store(conn, 0, old_size, use_node_cache)?;
            let old_checkpoint = Checkpoint::new(old_root, old_size);
            let mut bytes = Vec::new();
            rfc6962_consistency_path(
                old_size,
                0,
                self.len,
                true,
                &mut |s, e| self.subtree_hash_from_store(conn, s, e, use_node_cache),
                &mut bytes,
            )?;
            if let Ok(proof) = ConsistencyProof::try_from_bytes(bytes)
                && checkpoint
                    .verify_consistency(&old_checkpoint, &proof)
                    .is_ok()
            {
                return Ok(Some(proof));
            }
        }
        Err(CellError::LedgerCorrupt {
            seq: old_size,
            reason: "transparency consistency proof failed self-verification".to_owned(),
        })
    }
}

fn rfc6962_inclusion_path(
    m: u64,
    offset: u64,
    n: u64,
    subtree: &mut impl FnMut(u64, u64) -> Result<[u8; 32], CellError>,
    out: &mut Vec<u8>,
) -> Result<(), CellError> {
    if n <= 1 {
        return Ok(());
    }
    let k = largest_power_of_two_less_than(n);
    if m < k {
        rfc6962_inclusion_path(m, offset, k, subtree, out)?;
        out.extend_from_slice(&subtree(
            offset.saturating_add(k),
            offset.saturating_add(n),
        )?);
    } else {
        rfc6962_inclusion_path(
            m.saturating_sub(k),
            offset.saturating_add(k),
            n.saturating_sub(k),
            subtree,
            out,
        )?;
        out.extend_from_slice(&subtree(offset, offset.saturating_add(k))?);
    }
    Ok(())
}

fn rfc6962_consistency_path(
    m: u64,
    offset: u64,
    n: u64,
    complete: bool,
    subtree: &mut impl FnMut(u64, u64) -> Result<[u8; 32], CellError>,
    out: &mut Vec<u8>,
) -> Result<(), CellError> {
    if m == n {
        if !complete {
            out.extend_from_slice(&subtree(offset, offset.saturating_add(n))?);
        }
        return Ok(());
    }
    let k = largest_power_of_two_less_than(n);
    if m <= k {
        rfc6962_consistency_path(m, offset, k, complete, subtree, out)?;
        out.extend_from_slice(&subtree(
            offset.saturating_add(k),
            offset.saturating_add(n),
        )?);
    } else {
        rfc6962_consistency_path(
            m.saturating_sub(k),
            offset.saturating_add(k),
            n.saturating_sub(k),
            false,
            subtree,
            out,
        )?;
        out.extend_from_slice(&subtree(offset, offset.saturating_add(k))?);
    }
    Ok(())
}

pub(crate) fn load<E: SqlEngine>(conn: &E) -> Result<ReceiptLog, CellError> {
    load_bound(conn, None)
}

/// [`load`], and OPEN-CHECKPOINT-1: when an authenticated Merkle frontier
/// matches `checkpoint`, open in O(log N) + O(delta) by loading only receipts
/// committed after `checkpoint.head.commits`; otherwise verify from receipt 1
/// and confirm the first `checkpoint.head.commits` receipts rebuild the root.
///
/// # Errors
/// SQL failures, or a root/contiguity mismatch.
pub(crate) fn load_bound<E: SqlEngine>(
    conn: &E,
    checkpoint: Option<&crate::open_checkpoint::OpenCheckpoint>,
) -> Result<ReceiptLog, CellError> {
    if let Some(checkpoint) = checkpoint
        && let Some(mut log) = load_authentic_frontier(conn, checkpoint)?
    {
        let max_seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(\"commit_seq\"), 0) FROM \"_norn_receipt\"",
            &[],
            |row| row.get(0),
        )?;
        let max_seq = to_u64(max_seq, "commit_seq")?;
        if max_seq < checkpoint.head.commits {
            return Err(crate::open_checkpoint::corrupt(
                max_seq,
                "the cell holds fewer receipts than it covers",
            ));
        }
        let mut expected = checkpoint.head.commits;
        let from = to_i64(checkpoint.head.commits, "commit_seq")?;
        for row in conn.query(
            "SELECT commit_seq, receipt_hash FROM _norn_receipt WHERE commit_seq > ?1 ORDER BY commit_seq",
            params![from],
        )? {
            let row = SqlRow(row);
            let commit = to_u64(row.get(0)?, "commit_seq")?;
            expected = expected
                .checked_add(1)
                .ok_or(CellError::OutOfRange("commit_seq"))?;
            if commit != expected {
                return Err(CellError::LedgerCorrupt {
                    seq: expected,
                    reason: "receipt commit sequence is not contiguous".to_owned(),
                });
            }
            log.push(row.get::<String>(1)?);
        }
        return Ok(log);
    }

    let mut log = ReceiptLog::new();
    let check = |log: &ReceiptLog, checkpoint: &crate::open_checkpoint::OpenCheckpoint| {
        if crate::open_checkpoint::root_hex(log.root().as_bytes()) == checkpoint.receipts_root {
            Ok(())
        } else {
            Err(crate::open_checkpoint::corrupt(
                checkpoint.head.commits,
                "the receipts it covers no longer rebuild its root",
            ))
        }
    };
    if let Some(checkpoint) = checkpoint
        && checkpoint.head.commits == 0
    {
        check(&log, checkpoint)?;
    }
    let mut expected = 0_u64;
    for row in conn.query(
        "SELECT commit_seq, receipt_hash FROM _norn_receipt ORDER BY commit_seq",
        &[],
    )? {
        let row = SqlRow(row);
        let commit = to_u64(row.get(0)?, "commit_seq")?;
        expected = expected
            .checked_add(1)
            .ok_or(CellError::OutOfRange("commit_seq"))?;
        if commit != expected {
            return Err(CellError::LedgerCorrupt {
                seq: expected,
                reason: "receipt commit sequence is not contiguous".to_owned(),
            });
        }
        log.push(row.get::<String>(1)?);
        if let Some(checkpoint) = checkpoint
            && log.len() == checkpoint.head.commits
        {
            check(&log, checkpoint)?;
        }
    }
    if checkpoint.is_some_and(|checkpoint| log.len() < checkpoint.head.commits) {
        return Err(crate::open_checkpoint::corrupt(
            log.len(),
            "the cell holds fewer receipts than it covers",
        ));
    }
    Ok(log)
}

/// Deterministic unsigned RFC 6962 `get-sth` JSON. Timestamp zero makes no
/// time claim; a witness must supply its own signed time and log identity.
///
/// # Errors
/// Returns a JSON serialization error.
pub fn checkpoint_json(checkpoint: &Checkpoint) -> Result<String, serde_json::Error> {
    #[derive(Serialize)]
    struct TreeHead {
        tree_size: u64,
        timestamp: u64,
        sha256_root_hash: String,
    }
    serde_json::to_string(&TreeHead {
        tree_size: checkpoint.num_leaves(),
        timestamp: 0,
        sha256_root_hash: STANDARD.encode(checkpoint.as_bytes()),
    })
}

impl<E: SqlEngine> CellStore<E> {
    pub(crate) fn refresh_transparency(&self) -> Result<(), CellError> {
        let mut log = self.transparency.borrow_mut();
        let from = to_i64(log.len(), "transparency size")?;
        for row in self.conn.query(
            "SELECT receipt_hash FROM _norn_receipt WHERE commit_seq > ?1 ORDER BY commit_seq",
            params![from],
        )? {
            log.push(SqlRow(row).get::<String>(0)?);
        }
        Ok(())
    }

    /// Current receipt-stream commitment. Ordinary commits append in O(log n)
    /// hash work after SQL success. Checkpointed opens load the authenticated
    /// O(log n) frontier plus post-checkpoint receipts; no network is involved.
    ///
    /// # Errors
    /// `core.world.fork_evidence_forbidden` in a fork (FORK-EVIDENCE-1).
    /// SQL failures while catching up receipts from another store handle.
    pub fn transparency_checkpoint(&self) -> Result<Checkpoint, CellError> {
        self.refuse_fork_evidence()?;
        self.read().check_history("transparency reads")?;
        self.refresh_transparency()?;
        Ok(Checkpoint(self.transparency.borrow().root()))
    }

    /// Inclusion at a zero-based receipt index in the current checkpoint.
    /// Returns None for an absent index, including the empty tree.
    ///
    /// # Errors
    /// `core.world.fork_evidence_forbidden` in a fork (FORK-EVIDENCE-1).
    /// SQL failures while catching up receipts from another store handle.
    pub fn transparency_inclusion(
        &self,
        index: usize,
    ) -> Result<Option<InclusionProof>, CellError> {
        self.refuse_fork_evidence()?;
        self.read().check_history("transparency reads")?;
        self.refresh_transparency()?;
        let idx =
            u64::try_from(index).map_err(|_err| CellError::OutOfRange("transparency index"))?;
        self.transparency
            .borrow()
            .prove_inclusion_with_store(&self.conn, idx)
    }

    /// Consistency from a previously retained nonempty tree size to the
    /// current tree. Verify against both retained roots using Norn's checked
    /// `Checkpoint::verify_consistency`. Empty prefixes carry no commitment
    /// and are refused. Equal-size proofs detect conflicting roots too.
    ///
    /// # Errors
    /// `core.world.fork_evidence_forbidden` in a fork (FORK-EVIDENCE-1).
    /// SQL failures or a tree too large for this platform.
    pub fn transparency_consistency(
        &self,
        old_size: u64,
    ) -> Result<Option<ConsistencyProof>, CellError> {
        self.refuse_fork_evidence()?;
        self.read().check_history("transparency reads")?;
        self.refresh_transparency()?;
        self.transparency
            .borrow()
            .prove_consistency_with_store(&self.conn, old_size)
    }
}

#[cfg(test)]
mod rfc6962_vectors;
