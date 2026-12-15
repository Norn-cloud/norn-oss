//! RFC 6962 commitments to canonical committed receipt digests.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use transparency_sha2::{Digest as _, Sha256};

use crate::{
    CellError, HostStore,
    engine::{SqlEngine, SqlRow, params},
    system::RECEIPT,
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

fn subtree_hash(leaves: &[[u8; 32]]) -> [u8; 32] {
    match leaves {
        [] => Sha256::digest(b"").into(),
        [only] => *only,
        _ => {
            let split = usize::try_from(largest_pow2_lt(u64::try_from(leaves.len()).unwrap_or(0)))
                .unwrap_or(0);
            let (l, r) = leaves.split_at(split);
            let mut h = Sha256::new();
            h.update([1_u8]);
            h.update(subtree_hash(l));
            h.update(subtree_hash(r));
            h.finalize().into()
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ReceiptLog {
    leaves: Vec<[u8; 32]>,
}

impl ReceiptLog {
    pub(crate) const fn new() -> Self {
        Self { leaves: Vec::new() }
    }

    pub(crate) fn len(&self) -> u64 {
        u64::try_from(self.leaves.len()).unwrap_or(u64::MAX)
    }

    pub(crate) fn push(&mut self, value: &str) {
        let mut h = Sha256::new();
        h.update([0_u8]);
        h.update(value.as_bytes());
        self.leaves.push(h.finalize().into());
    }

    pub(crate) fn root(&self) -> ct_merkle::RootHash<Sha256> {
        ct_merkle::RootHash::new(subtree_hash(&self.leaves).into(), self.len())
    }

    fn range_hash(&self, start: u64, end: u64) -> Result<[u8; 32], CellError> {
        let s = usize::try_from(start).map_err(|_err| CellError::OutOfRange("merkle index"))?;
        let e = usize::try_from(end).map_err(|_err| CellError::OutOfRange("merkle index"))?;
        self.leaves
            .get(s..e)
            .map(subtree_hash)
            .ok_or(CellError::OutOfRange("merkle range"))
    }

    fn rfc6962_path(
        &self,
        m: u64,
        offset: u64,
        n: u64,
        complete: Option<bool>,
        out: &mut Vec<u8>,
    ) -> Result<(), CellError> {
        if let Some(c) = complete {
            if m == n {
                if !c {
                    out.extend_from_slice(&self.range_hash(offset, offset.saturating_add(n))?);
                }
                return Ok(());
            }
        } else if n <= 1 {
            return Ok(());
        }
        let k = largest_pow2_lt(n);
        let go_left = if complete.is_some() { m <= k } else { m < k };
        if go_left {
            self.rfc6962_path(m, offset, k, complete, out)?;
            out.extend_from_slice(
                &self.range_hash(offset.saturating_add(k), offset.saturating_add(n))?,
            );
        } else {
            self.rfc6962_path(
                m.saturating_sub(k),
                offset.saturating_add(k),
                n.saturating_sub(k),
                complete.map(|_| false),
                out,
            )?;
            out.extend_from_slice(&self.range_hash(offset, offset.saturating_add(k))?);
        }
        Ok(())
    }

    pub(crate) fn prove_inclusion(&self, index: u64) -> Result<InclusionProof, CellError> {
        let mut bytes = Vec::new();
        self.rfc6962_path(index, 0, self.len(), None, &mut bytes)?;
        InclusionProof::try_from_bytes(bytes)
            .map_err(|_err| CellError::OutOfRange("transparency inclusion proof"))
    }

    pub(crate) fn prove_consistency(&self, old_size: u64) -> Result<ConsistencyProof, CellError> {
        let mut bytes = Vec::new();
        self.rfc6962_path(old_size, 0, self.len(), Some(true), &mut bytes)?;
        ConsistencyProof::try_from_bytes(bytes)
            .map_err(|_err| CellError::OutOfRange("transparency consistency proof"))
    }
}

pub(crate) fn load<E: SqlEngine>(conn: &E) -> Result<ReceiptLog, CellError> {
    let mut log = ReceiptLog::new();
    for values in conn.query(
        &format!("SELECT \"receipt_hash\" FROM \"{RECEIPT}\" ORDER BY \"commit_seq\""),
        params![],
    )? {
        log.push(&SqlRow(values).get::<String>(0)?);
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
        (index < cp.num_leaves())
            .then(|| self.transparency.borrow().prove_inclusion(index))
            .transpose()
    }

    /// Consistency proof from `old_size` to the current tree size.
    pub fn transparency_consistency(
        &self,
        old_size: u64,
    ) -> Result<Option<ConsistencyProof>, CellError> {
        let cp = self.transparency_checkpoint()?;
        (old_size != 0 && old_size <= cp.num_leaves())
            .then(|| self.transparency.borrow().prove_consistency(old_size))
            .transpose()
    }
}
