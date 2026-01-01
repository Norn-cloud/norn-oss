//! Receipts authenticated by the store, indexed by their write identities so
//! repeated fact proofs against one receipt avoid rescanning its write span.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use super::{FactSnapshot, VERIFIED_RECEIPTS, unproven_snapshot};
use crate::codec::hash_json;
use crate::engine::SqlEngine;
use crate::read::StoreReader;
use crate::{CellError, Receipt};

type WriteIdentity<'a> = (Cow<'a, str>, u64, Cow<'a, str>);
type WrittenIndex = HashMap<WriteIdentity<'static>, WrittenDigests>;

#[derive(Debug)]
enum WrittenDigests {
    One(usize),
    Many(HashSet<String>),
}

impl WrittenDigests {
    fn digest_at(receipt: &Receipt, index: usize) -> Option<&str> {
        receipt.body.written.get(index)?.snapshot_sha256.as_deref()
    }

    fn insert(&mut self, receipt: &Receipt, index: usize, digest: &str) {
        match self {
            Self::One(first) => match Self::digest_at(receipt, *first) {
                Some(initial) if initial != digest => {
                    *self = Self::Many(HashSet::from([initial.to_owned(), digest.to_owned()]));
                }
                None => *first = index,
                Some(_) => {}
            },
            Self::Many(digests) => {
                digests.insert(digest.to_owned());
            }
        }
    }

    fn matches(&self, receipt: &Receipt, hash: &str) -> bool {
        match self {
            Self::One(index) => crate::receipt_commitment::receipt_digest_matches(
                Self::digest_at(receipt, *index),
                hash,
            ),
            Self::Many(digests) => digests.contains(hash),
        }
    }
}

/// A receipt authenticated by the store, with a write index shared by its
/// proofs. Multiple digests for the same identity preserve any-match semantics
/// on duplicate writes.
#[derive(Debug)]
pub(crate) struct IndexedReceipt {
    receipt: Arc<Receipt>,
    written: OnceLock<WrittenIndex>,
}

impl IndexedReceipt {
    pub(super) const fn new(receipt: Arc<Receipt>) -> Self {
        Self {
            receipt,
            written: OnceLock::new(),
        }
    }

    // Complete the index before a receipt enters the staged scrub frontier.
    pub(crate) fn for_scrub(receipt: Arc<Receipt>) -> Self {
        let indexed = Self::new(receipt);
        let _index = indexed.written();
        indexed
    }

    pub(crate) fn receipt(&self) -> &Receipt {
        &self.receipt
    }

    fn written(&self) -> &WrittenIndex {
        self.written.get_or_init(|| {
            let mut index = HashMap::with_capacity(self.receipt.body.written.len());
            for (position, row) in self.receipt.body.written.iter().enumerate() {
                let identity = (
                    Cow::Owned(row.key.clone()),
                    row.version,
                    Cow::Owned(row.object_type.clone()),
                );
                match index.entry(identity) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(WrittenDigests::One(position));
                    }
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        if let Some(digest) = &row.snapshot_sha256 {
                            entry.get_mut().insert(&self.receipt, position, digest);
                        }
                    }
                }
            }
            index
        })
    }

    fn digests<'a>(
        &'a self,
        snapshot: &'a FactSnapshot,
        kind: &'a str,
    ) -> Option<&'a WrittenDigests> {
        let written: &HashMap<WriteIdentity<'a>, WrittenDigests> = self.written();
        let identity: WriteIdentity<'a> = (
            Cow::Borrowed(snapshot.key.as_str()),
            snapshot.version,
            Cow::Borrowed(kind),
        );
        written.get(&identity)
    }

    pub(super) fn matches_snapshot(&self, snapshot: &FactSnapshot, hash: &str) -> bool {
        self.receipt.body.world == snapshot.world
            && self
                .digests(snapshot, &snapshot.object_type)
                .is_some_and(|digests| digests.matches(&self.receipt, hash))
    }

    pub(crate) fn matches_emission(&self, world: &str, snapshot: &FactSnapshot) -> bool {
        self.receipt.body.world == world
            && snapshot
                .lineage
                .iter()
                .any(|kind| self.digests(snapshot, kind).is_some())
    }
}

/// Where a fact proof gets the receipt of its snapshot's commit.
#[derive(Clone, Copy)]
pub(super) enum ProofReceipt<'r> {
    /// Load it from storage and check its body hash (cached per revision).
    Stored,
    /// Carried from an earlier read or scrub wake: never trusted until it
    /// equals the receipt stored and hash-checked in this revision or wake.
    Carried(&'r Arc<IndexedReceipt>),
}

impl<'r> ProofReceipt<'r> {
    pub(super) fn carried_for(self, commit: u64) -> Option<&'r Arc<IndexedReceipt>> {
        match self {
            Self::Carried(receipt) if receipt.receipt().body.commit_seq == commit => Some(receipt),
            Self::Stored | Self::Carried(_) => None,
        }
    }
}

impl<E: SqlEngine> StoreReader<'_, E> {
    /// The receipt at `commit`, its body hash checked. A commit that writes
    /// many facts is read once per fact proven from it; the check is reused
    /// while the connection's read revision is unchanged (no write between),
    /// as the dispute index is, so proving N facts of one commit hashes its
    /// receipt once rather than N times.
    pub(super) fn verified_receipt_at(
        &self,
        commit: u64,
    ) -> Result<Option<Arc<IndexedReceipt>>, CellError> {
        self.authenticated_receipt_at(commit, None)
    }

    /// As `verified_receipt_at`, binding a `carried` receipt to the
    /// stored one. Its first use in a read revision or wake reloads and
    /// hash-checks the stored receipt and refuses unless both are equal; the
    /// carried receipt then replaces the cache entry so its index is reused.
    pub(super) fn authenticated_receipt_at(
        &self,
        commit: u64,
        carried: Option<&Arc<IndexedReceipt>>,
    ) -> Result<Option<Arc<IndexedReceipt>>, CellError> {
        // Inside a transaction-scoped pass the revision is the pass itself.
        let cache_entry = match self.verified_receipts {
            crate::read::ScopedCache::None => None,
            crate::read::ScopedCache::InTransaction(cache) => Some((cache, (0, 0), true)),
            crate::read::ScopedCache::Shared(cache) => self
                .conn
                .read_cache_revision()?
                .map(|revision| (cache, revision, false)),
        };
        let cached = match cache_entry {
            Some((cache, revision, _)) => {
                let cache = cache.borrow();
                cache
                    .receipts
                    .get(&commit)
                    .filter(|_| cache.revision == Some(revision))
                    .map(Arc::clone)
            }
            None => None,
        };
        let stored = match cached {
            Some(cached) if carried.is_none_or(|carried| Arc::ptr_eq(carried, &cached)) => {
                return Ok(Some(cached));
            }
            Some(cached) => cached,
            None => {
                let Some(receipt) = self.receipt_at(commit)? else {
                    return Ok(None);
                };
                if hash_json(&receipt.body)? != receipt.hash {
                    return Err(unproven_snapshot());
                }
                Arc::new(IndexedReceipt::new(Arc::new(receipt)))
            }
        };
        let receipt = match carried {
            Some(carried) if carried.receipt() == stored.receipt() => Arc::clone(carried),
            Some(_) => return Err(unproven_snapshot()),
            None => stored,
        };
        if let Some((cache, revision, in_transaction)) = cache_entry
            && (in_transaction || self.conn.read_cache_revision()? == Some(revision))
        {
            let mut cache = cache.borrow_mut();
            if cache.revision != Some(revision) || cache.receipts.len() >= VERIFIED_RECEIPTS {
                cache.revision = Some(revision);
                cache.receipts.clear();
                cache.models.clear();
            }
            cache.receipts.insert(commit, Arc::clone(&receipt));
        }
        Ok(Some(receipt))
    }
}
