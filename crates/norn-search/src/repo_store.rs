//! Actor-native content-addressed Git/VFS store (`RepoStore`, inspired by
//! `enroute-compute` + `gix-object` over `object_store` without Raft).
//!
//! Designed to sit inside a single-writer Rivet Actor or Durable Object:
//! - Blobs, canonical Trees, and `model_hash`-pinned Commits are addressed by
//!   `SHA-256` (`ObjectId`) and verified on every read.
//! - Named refs advance via atomic compare-and-swap (`compare_and_swap_ref`).
//! - [`RepoStore::project_tree`] materializes only caller-authorized paths for
//!   virtual typed tool/skill folders (`#414` `nornfs`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::SearchError;

/// Lowercase hex SHA-256 content address of a repository object.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ObjectId(String);

impl ObjectId {
    /// Wraps a hex SHA-256 digest string as an [`ObjectId`].
    #[must_use]
    pub fn from_hex(hex: String) -> Self {
        Self(hex)
    }

    /// Returns the hex string representation of this digest.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A single entry inside a canonical [`Tree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEntry {
    /// Relative normalized path (e.g. `actions/purchasing/create.ts`).
    pub path: String,
    /// SHA-256 object ID of the blob storing this file's bytes.
    pub blob_id: ObjectId,
    /// Executable bit (`true` for scripts, `false` for regular files).
    pub executable: bool,
}

/// Canonical sorted file tree snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tree {
    /// Sorted, deduplicated file entries.
    pub entries: Vec<TreeEntry>,
}

/// Immutable commit object pinned to a Norn `(definitions_version, model_hash)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    /// Root [`Tree`] object ID.
    pub tree_id: ObjectId,
    /// Optional parent commit ID (`None` for root commit).
    pub parent_id: Option<ObjectId>,
    /// Author identifier (verified principal or actor ID).
    pub author: String,
    /// Commit summary message.
    pub message: String,
    /// Optional Norn `model_hash` pinning the generated tool/skill tree.
    pub model_hash: Option<String>,
    /// Deterministic logical timestamp (caller-supplied, never wall clock).
    pub timestamp_ms: i64,
}

/// Envelope stored under a content-addressed [`ObjectId`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RepoObject {
    /// Raw file bytes.
    Blob {
        /// UTF-8 or binary file content.
        bytes: Vec<u8>,
    },
    /// Canonical sorted file tree.
    Tree(Tree),
    /// Immutable commit metadata.
    Commit(Commit),
}

/// In-memory single-writer actor repository store (with optional `object_store`
/// flush/sync for durable blob persistence).
#[derive(Debug, Clone, Default)]
pub struct RepoStore {
    objects: BTreeMap<ObjectId, Vec<u8>>,
    refs: BTreeMap<String, ObjectId>,
}

impl RepoStore {
    /// Creates an empty [`RepoStore`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores raw bytes as a content-addressed `Blob` and returns its [`ObjectId`].
    ///
    /// # Errors
    /// Returns [`SearchError::Codec`] if envelope encoding fails.
    pub fn put_blob(&mut self, bytes: Vec<u8>) -> Result<ObjectId, SearchError> {
        self.put_object(&RepoObject::Blob { bytes })
    }

    /// Stores a canonical [`Tree`] (validating and sorting all paths) and returns
    /// its [`ObjectId`].
    ///
    /// # Errors
    /// Returns [`SearchError::InvalidPath`] if any entry path is empty, absolute,
    /// or contains `..`.
    pub fn put_tree(&mut self, mut entries: Vec<TreeEntry>) -> Result<ObjectId, SearchError> {
        for entry in &entries {
            validate_repo_path(&entry.path)?;
        }
        entries.sort_by(|lhs, rhs| lhs.path.cmp(&rhs.path));
        entries.dedup_by(|rhs, lhs| lhs.path == rhs.path);
        self.put_object(&RepoObject::Tree(Tree { entries }))
    }

    /// Stores a [`Commit`] object and returns its [`ObjectId`].
    ///
    /// # Errors
    /// Returns [`SearchError::MissingObject`] if `commit.tree_id` (or `parent_id`)
    /// is not present in the store.
    pub fn put_commit(&mut self, commit: Commit) -> Result<ObjectId, SearchError> {
        if !self.objects.contains_key(&commit.tree_id) {
            return Err(SearchError::MissingObject(commit.tree_id.0));
        }
        if let Some(parent) = &commit.parent_id
            && !self.objects.contains_key(parent)
        {
            return Err(SearchError::MissingObject(parent.0.clone()));
        }
        self.put_object(&RepoObject::Commit(commit))
    }

    /// Loads and cryptographically verifies an object by its [`ObjectId`].
    ///
    /// # Errors
    /// Returns [`SearchError::MissingObject`], [`SearchError::IntegrityMismatch`],
    /// or [`SearchError::Codec`].
    pub fn get_object(&self, id: &ObjectId) -> Result<RepoObject, SearchError> {
        let raw = self
            .objects
            .get(id)
            .ok_or_else(|| SearchError::MissingObject(id.0.clone()))?;
        let computed = sha256_hex(raw);
        if computed != id.0 {
            return Err(SearchError::IntegrityMismatch {
                expected: id.0.clone(),
                actual: computed,
            });
        }
        serde_json::from_slice(raw).map_err(|err| SearchError::Codec(err.to_string()))
    }

    /// Atomically updates `ref_name` from `expected_old` to `new_commit` (CAS).
    ///
    /// # Errors
    /// Returns [`SearchError::MissingObject`] if `new_commit` does not exist or
    /// [`SearchError::RefConflict`] if the current ref value differs from
    /// `expected_old`.
    pub fn compare_and_swap_ref(
        &mut self,
        ref_name: &str,
        expected_old: Option<&ObjectId>,
        new_commit: ObjectId,
    ) -> Result<(), SearchError> {
        if !self.objects.contains_key(&new_commit) {
            return Err(SearchError::MissingObject(new_commit.0));
        }
        let current = self.refs.get(ref_name);
        if current != expected_old {
            return Err(SearchError::RefConflict {
                ref_name: ref_name.to_owned(),
                expected: expected_old.map(|id| id.0.clone()),
                actual: current.map(|id| id.0.clone()),
            });
        }
        self.refs.insert(ref_name.to_owned(), new_commit);
        Ok(())
    }

    /// Resolves a ref name to its current commit [`ObjectId`].
    #[must_use]
    pub fn resolve_ref(&self, ref_name: &str) -> Option<&ObjectId> {
        self.refs.get(ref_name)
    }

    /// Returns the stored raw canonical bytes for `id` (for persisting to SQLite
    /// or object storage).
    #[must_use]
    pub fn raw_object(&self, id: &ObjectId) -> Option<&[u8]> {
        self.objects.get(id).map(Vec::as_slice)
    }

    /// Hydrates a persisted raw object into the store after verifying its
    /// SHA-256 digest matches `id`.
    ///
    /// # Errors
    /// Returns [`SearchError::IntegrityMismatch`] if the digest fails verification.
    pub fn hydrate_raw_object(&mut self, id: ObjectId, raw: Vec<u8>) -> Result<(), SearchError> {
        let computed = sha256_hex(&raw);
        if computed != id.0 {
            return Err(SearchError::IntegrityMismatch {
                expected: id.0,
                actual: computed,
            });
        }
        self.objects.insert(id, raw);
        Ok(())
    }

    /// Hydrates a persisted ref pointer into the store after verifying its
    /// target object is present.
    ///
    /// # Errors
    /// Returns [`SearchError::MissingObject`] if `commit_id` is absent.
    pub fn hydrate_ref(
        &mut self,
        ref_name: String,
        commit_id: ObjectId,
    ) -> Result<(), SearchError> {
        if !self.objects.contains_key(&commit_id) {
            return Err(SearchError::MissingObject(commit_id.0));
        }
        self.refs.insert(ref_name, commit_id);
        Ok(())
    }

    /// Materializes a caller-scoped virtual file map (`path -> bytes`) for
    /// `commit_id`, omitting every path not present in `allowed_paths`.
    ///
    /// # Errors
    /// Returns [`SearchError::MissingObject`], [`SearchError::IntegrityMismatch`],
    /// or [`SearchError::Codec`].
    pub fn project_tree(
        &self,
        commit_id: &ObjectId,
        allowed_paths: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, Vec<u8>>, SearchError> {
        let RepoObject::Commit(commit) = self.get_object(commit_id)? else {
            return Err(SearchError::InvalidSegment(format!(
                "{} is not a commit",
                commit_id.0
            )));
        };
        let RepoObject::Tree(tree) = self.get_object(&commit.tree_id)? else {
            return Err(SearchError::InvalidSegment(format!(
                "{} is not a tree",
                commit.tree_id.0
            )));
        };

        let mut projected = BTreeMap::new();
        for entry in tree.entries {
            if !BTreeSet::contains(allowed_paths, &entry.path) {
                continue;
            }
            let RepoObject::Blob { bytes } = self.get_object(&entry.blob_id)? else {
                return Err(SearchError::InvalidSegment(format!(
                    "{} is not a blob",
                    entry.blob_id.0
                )));
            };
            projected.insert(entry.path, bytes);
        }
        Ok(projected)
    }

    /// Corrupts raw stored bytes for `id` (test helper for integrity-check proofs).
    #[cfg(test)]
    pub(crate) fn corrupt_raw_for_test(&mut self, id: &ObjectId) {
        if let Some(raw) = self.objects.get_mut(id)
            && let Some(first) = raw.first_mut()
        {
            *first ^= 0xFF;
        }
    }

    /// Persists a single content-addressed object to `object_store` under
    /// `{prefix}/objects/{oid}`.
    ///
    /// # Errors
    /// Returns [`SearchError::MissingObject`] or [`SearchError::ObjectStore`].
    #[cfg(feature = "object-store")]
    pub async fn sync_object_to_store(
        &self,
        store: &dyn object_store::ObjectStore,
        prefix: &str,
        id: &ObjectId,
    ) -> Result<(), SearchError> {
        let raw = self
            .objects
            .get(id)
            .ok_or_else(|| SearchError::MissingObject(id.0.clone()))?;
        let key = format!("{prefix}/objects/{}", id.0);
        let path = object_store::path::Path::from(key);
        let payload = object_store::PutPayload::from_bytes(bytes::Bytes::copy_from_slice(raw));
        store
            .put(&path, payload)
            .await
            .map_err(|err| SearchError::ObjectStore(err.to_string()))?;
        Ok(())
    }

    /// Fetches and verifies a content-addressed object from `object_store` and
    /// caches it locally.
    ///
    /// # Errors
    /// Returns [`SearchError::ObjectStore`] or [`SearchError::IntegrityMismatch`].
    #[cfg(feature = "object-store")]
    pub async fn fetch_object_from_store(
        &mut self,
        store: &dyn object_store::ObjectStore,
        prefix: &str,
        id: &ObjectId,
    ) -> Result<RepoObject, SearchError> {
        let key = format!("{prefix}/objects/{}", id.0);
        let path = object_store::path::Path::from(key);
        let raw = store
            .get(&path)
            .await
            .map_err(|err| SearchError::ObjectStore(err.to_string()))?
            .bytes()
            .await
            .map_err(|err| SearchError::ObjectStore(err.to_string()))?
            .to_vec();
        let computed = sha256_hex(&raw);
        if computed != id.0 {
            return Err(SearchError::IntegrityMismatch {
                expected: id.0.clone(),
                actual: computed,
            });
        }
        let parsed =
            serde_json::from_slice(&raw).map_err(|err| SearchError::Codec(err.to_string()))?;
        self.objects.insert(id.clone(), raw);
        Ok(parsed)
    }

    fn put_object(&mut self, object: &RepoObject) -> Result<ObjectId, SearchError> {
        let raw = norn_canonical::canonical_json_of(object)
            .map_err(|err| SearchError::Codec(err.to_string()))?;
        let id = ObjectId(sha256_hex(&raw));
        self.objects.entry(id.clone()).or_insert(raw);
        Ok(id)
    }
}

fn validate_repo_path(path: &str) -> Result<(), SearchError> {
    if path.is_empty() || path.starts_with('/') || path.ends_with('/') {
        return Err(SearchError::InvalidPath(path.to_owned()));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(SearchError::InvalidPath(path.to_owned()));
        }
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    norn_canonical::hex::encode(&digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tampered_blob_fails_integrity_verification() -> Result<(), SearchError> {
        let mut repo = RepoStore::new();
        let id = repo.put_blob(b"export async function listIssues() {}".to_vec())?;
        repo.corrupt_raw_for_test(&id);
        let err = repo.get_object(&id);
        assert!(matches!(err, Err(SearchError::IntegrityMismatch { .. })));
        Ok(())
    }
}
