use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use transparency_sha2::{Digest as _, Sha256};

use crate::{
    CellError, HostStore,
    engine::{MAX_SAFE_INTEGER, SqlEngine, params_ref},
};

const MAX_TREE_SIZE: u64 = 1_u64 << 63;

#[derive(Debug, thiserror::Error)]
#[error("invalid transparency proof or checkpoint")]
pub struct ProofError;

macro_rules! proof_wrapper {
    ($name:ident, $inner:ident, $max_hashes:expr) => {
        #[derive(Clone, Debug)]
        pub struct $name(ct_merkle::$inner<Sha256>);

        impl $name {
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

    pub(crate) fn followed_by(&self, log: &Self, value: &str) -> bool {
        let mut next = self.clone();
        next.push(value);
        next == *log
    }

    pub(crate) fn push(&mut self, value: &str) {
        self.push_leaf(leaf_hash(value));
    }

    fn push_leaf(&mut self, mut hash: [u8; 32]) {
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

    pub(crate) fn kept(&self) -> Vec<u8> {
        self.peaks.iter().flat_map(|(_, hash)| *hash).collect()
    }

    fn from_kept(num_leaves: u64, kept: &[u8]) -> Option<Self> {
        let levels = (0_u8..63)
            .rev()
            .filter(|level| (num_leaves >> level) & 1 == 1);
        let peaks = levels
            .zip(kept.chunks(32))
            .map(|(level, hash)| Some((level, <[u8; 32]>::try_from(hash).ok()?)))
            .collect::<Option<Vec<_>>>()?;
        if peaks.len().checked_mul(32) != Some(kept.len()) {
            return None;
        }
        Self::from_peaks(num_leaves, peaks)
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

pub(crate) fn kept<E: SqlEngine>(
    conn: &E,
    num_leaves: u64,
) -> Result<Option<ReceiptLog>, CellError> {
    let stored = conn.query_optional_ref(
        r#"SELECT "commit_seq","peaks" FROM "_norn_clock" WHERE "id"=1 AND typeof("commit_seq")='integer' AND typeof("peaks")='blob'"#,
        params_ref![],
        |row| Ok((row.get::<i64>(0)?, row.get::<Vec<u8>>(1)?)),
    )?;
    Ok(stored.and_then(|(commits, peaks)| {
        crate::history_selection::decode_high_water(Some(commits), MAX_SAFE_INTEGER)
            .filter(|commits| *commits == num_leaves)?;
        ReceiptLog::from_kept(num_leaves, &peaks)
    }))
}

pub(crate) fn with_receipt<E: SqlEngine>(
    conn: &E,
    held: &ReceiptLog,
    commit_seq: u64,
    receipt_hash: &str,
) -> Result<ReceiptLog, CellError> {
    let before = commit_seq.saturating_sub(1);
    let mut log = match kept(conn, before)?.filter(|kept| kept == held) {
        Some(kept) => kept,
        None => from_receipts(conn)?,
    };
    log.push(receipt_hash);
    Ok(log)
}

fn range_hash(leaves: &[[u8; 32]]) -> [u8; 32] {
    let mut log = ReceiptLog::new();
    for leaf in leaves {
        log.push_leaf(*leaf);
    }
    log.root_digest()
}

fn rfc6962_path(at: usize, leaves: &[[u8; 32]], complete: Option<bool>, out: &mut Vec<u8>) {
    if let Some(known) = complete {
        if at == leaves.len() {
            if !known {
                out.extend_from_slice(&range_hash(leaves));
            }
            return;
        }
    } else if leaves.len() <= 1 {
        return;
    }
    let half = leaves.len().next_power_of_two() >> 1;
    let (left, right) = leaves.split_at(half);
    let goes_left = if complete.is_some() {
        at <= half
    } else {
        at < half
    };
    let beside = if goes_left {
        rfc6962_path(at, left, complete, out);
        right
    } else {
        let known = complete.map(|_known| false);
        rfc6962_path(at.saturating_sub(half), right, known, out);
        left
    };
    out.extend_from_slice(&range_hash(beside));
}

fn each_receipt<E: SqlEngine>(conn: &E, mut read: impl FnMut(&str)) -> Result<(), CellError> {
    let mut after = 0_u64;
    loop {
        let rows = crate::commit_log::heads_after(conn, after, 256)?;
        if rows.is_empty() {
            return Ok(());
        }
        for (commit_seq, head) in rows {
            if after.checked_add(1) != Some(commit_seq) {
                return Err(CellError::LedgerCorrupt {
                    seq: commit_seq,
                    reason: "the commit before this one is missing".to_owned(),
                });
            }
            after = commit_seq;
            read(&head.receipt);
        }
    }
}

pub(crate) fn from_receipts<E: SqlEngine>(conn: &E) -> Result<ReceiptLog, CellError> {
    let mut log = ReceiptLog::new();
    each_receipt(conn, |receipt| log.push(receipt))?;
    Ok(log)
}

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
        self.forget_checked_history();
        self.transparency.replace(from_receipts(&self.conn)?);
        Ok(())
    }

    fn leaves_at(&self, at: u64, size: u64) -> Result<(usize, Vec<[u8; 32]>), CellError> {
        let mut leaves = Vec::new();
        each_receipt(&self.conn, |receipt| leaves.push(leaf_hash(receipt)))?;
        let known = self.transparency.borrow();
        if known.len() != size || known.root_digest() != range_hash(&leaves) {
            return Err(CellError::OutOfRange("receipt tree"));
        }
        let at = usize::try_from(at).map_err(|_err| CellError::OutOfRange("receipt number"))?;
        Ok((at, leaves))
    }

    pub fn transparency_checkpoint(&self) -> Result<Checkpoint, CellError> {
        self.read().check_history("transparency checkpoint")?;
        if self.transparency.borrow().len() != self.read().head_commit_seq()? {
            self.refresh_transparency()?;
        }
        Ok(Checkpoint(self.transparency.borrow().root()))
    }

    pub fn transparency_inclusion(&self, index: u64) -> Result<Option<InclusionProof>, CellError> {
        let cp = self.transparency_checkpoint()?;
        let size = cp.num_leaves();
        if index >= size {
            return Ok(None);
        }
        let (at, leaves) = self.leaves_at(index, size)?;
        let mut bytes = Vec::new();
        rfc6962_path(at, &leaves, None, &mut bytes);
        let proof = InclusionProof::try_from_bytes(bytes)
            .map_err(|_err| CellError::OutOfRange("transparency inclusion proof"))?;
        Ok(Some(proof))
    }

    pub fn transparency_consistency(
        &self,
        old_size: u64,
    ) -> Result<Option<ConsistencyProof>, CellError> {
        let cp = self.transparency_checkpoint()?;
        let size = cp.num_leaves();
        if old_size == 0 || old_size > size {
            return Ok(None);
        }
        let (at, leaves) = self.leaves_at(old_size, size)?;
        let mut bytes = Vec::new();
        rfc6962_path(at, &leaves, Some(true), &mut bytes);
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
                let split = leaves.len().next_power_of_two() / 2;
                let (l, r) = leaves.split_at(split);
                internal_hash(&reference_subtree(l), &reference_subtree(r))
            }
        }
    }

    #[test]
    fn merkle_frontier_matches_rfc6962_reference_across_sizes() {
        let mut frontier = ReceiptLog::new();
        let mut leaves = Vec::new();
        let mut roots = Vec::new();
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
            let kept = frontier.kept();
            let (mut rest, mut expected_kept) = (leaves.as_slice(), Vec::new());
            while !rest.is_empty() {
                let (whole, after) = rest.split_at(1_usize.rotate_left(rest.len().ilog2()));
                expected_kept.extend_from_slice(&reference_subtree(whole));
                rest = after;
            }
            assert_eq!(kept, expected_kept);
            assert_eq!(ReceiptLog::from_kept(i, &kept).as_ref(), Some(&frontier));
            let (short, long) = (kept.get(1..), [kept.as_slice(), &[0; 32]].concat());
            for other in [short, Some(&long)] {
                assert!(other.is_some_and(|other| ReceiptLog::from_kept(i, other).is_none()));
            }
            let root = Checkpoint(frontier.root());
            roots.push(root.clone());
            for (at, old) in (0_u64..).zip(&roots) {
                let place = usize::try_from(at).unwrap_or(usize::MAX);
                let path = |place, complete| {
                    let mut path = Vec::new();
                    rfc6962_path(place, &leaves, complete, &mut path);
                    path
                };
                let proof = InclusionProof::try_from_bytes(path(place, None));
                let holds = |number: u64| {
                    let value = format!("receipt-{number:04}");
                    let proof = proof.as_ref().ok();
                    proof.is_some_and(|proof| root.verify_inclusion(&value, at, proof).is_ok())
                };
                let (own, next) = (at.saturating_add(1), at.saturating_add(2));
                assert!(holds(own) && !holds(next), "{at} of {i}");
                let path = path(place.saturating_add(1), Some(true));
                let proof = ConsistencyProof::try_from_bytes(path);
                let proof = proof.and_then(|proof| root.verify_consistency(old, &proof));
                assert!(proof.is_ok(), "{at} of {i}");
            }
        }
        assert!(ReceiptLog::from_peaks(2, vec![(0, [0; 32]), (0, [0; 32])]).is_none());
    }
}
