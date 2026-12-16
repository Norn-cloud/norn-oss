#![doc = " Portable repository manifest, pack-layer metadata, and push policy judge contracts."]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::GitLakeError;
use super::hash::{GitHashFormat, GitOid, sha256_hex};
use super::pack::{PackLayerIndex, PackObjectEntry};
use super::pktline::validate_ref_name;

#[doc = " Canonical format identifier for [`GitRepoManifest`]."]
pub const GIT_MANIFEST_FORMAT: &str = "norn.git.manifest/1";

#[doc = " Default symbolic `HEAD` target for newly initialized repositories."]
pub const DEFAULT_HEAD_REF: &str = "refs/heads/main";

#[doc = " Metadata and byte-range index for one immutable pack layer in object storage."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackLayerMeta {
    #[doc = " Deterministic content-derived layer identifier."]
    pub layer_id: String,
    #[doc = " LSM tier (`0` for fresh push layers, `1` for compacted layers)."]
    pub level: u8,
    #[doc = " Full object-store key pointing to the immutable `.pack` blob."]
    pub object_path: String,
    #[doc = " Expected lowercase `SHA-256` hex digest of the complete `.pack` blob."]
    pub whole_sha256: String,
    #[doc = " Total byte length of the immutable `.pack` blob."]
    pub total_bytes: u64,
    #[doc = " Number of unique Git objects contained in this pack layer."]
    pub object_count: u64,
    #[doc = " Byte-range object index enabling `O(1)` verified range reads."]
    pub index: PackLayerIndex,
}

#[doc = " CAS-versioned repository manifest uniting refs and immutable LSM pack layers."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitRepoManifest {
    #[doc = " Format identifier (`norn.git.manifest/1`)."]
    pub format: String,
    #[doc = " Monotonically increasing manifest generation (`0` before first commit)."]
    pub generation: u64,
    #[doc = " `SHA-256` hex digest of the immediately preceding manifest bytes, if any."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_manifest_sha256: Option<String>,
    #[doc = " Owning organization identifier."]
    pub org_id: String,
    #[doc = " Owning environment identifier."]
    pub environment_id: String,
    #[doc = " Repository identifier."]
    pub repo_id: String,
    #[doc = " Git object digest format (`sha1` or `sha256`)."]
    pub hash_format: GitHashFormat,
    #[doc = " Default branch reference advertised as `HEAD` when present."]
    pub head_ref: String,
    #[doc = " Current ref table mapping ref names to lowercase hex OIDs."]
    pub refs: BTreeMap<String, String>,
    #[doc = " Active immutable pack layers ordered from oldest to newest."]
    pub layers: Vec<PackLayerMeta>,
}

impl GitRepoManifest {
    #[doc = " Create an empty genesis manifest (`generation == 0`) for a repository."]
    #[must_use]
    pub fn empty(
        org_id: impl Into<String>,
        environment_id: impl Into<String>,
        repo_id: impl Into<String>,
        hash_format: GitHashFormat,
        head_ref: impl Into<String>,
    ) -> Self {
        Self {
            format: GIT_MANIFEST_FORMAT.to_owned(),
            generation: 0,
            parent_manifest_sha256: None,
            org_id: org_id.into(),
            environment_id: environment_id.into(),
            repo_id: repo_id.into(),
            hash_format,
            head_ref: head_ref.into(),
            refs: BTreeMap::new(),
            layers: Vec::new(),
        }
    }

    #[doc = " Encode this manifest into canonical JSON bytes."]
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, GitLakeError> {
        let json = crate::codec::canonical_json(self)
            .map_err(|err| GitLakeError::Manifest(err.to_string()))?;
        Ok(json.into_bytes())
    }

    #[doc = " Compute the `SHA-256` hex digest of this manifest's canonical JSON bytes."]
    pub fn sha256(&self) -> Result<String, GitLakeError> {
        Ok(sha256_hex(&self.canonical_bytes()?))
    }

    #[doc = " Parse and validate a [`GitRepoManifest`] from raw JSON bytes."]
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, GitLakeError> {
        let manifest: Self = serde_json::from_slice(bytes)?;
        manifest.validate()?;
        Ok(manifest)
    }

    #[doc = " Validate structural invariants, tenant/repo path segments, refs, and pack layer paths."]
    pub fn validate(&self) -> Result<(), GitLakeError> {
        if self.format != GIT_MANIFEST_FORMAT {
            return Err(GitLakeError::Manifest(format!(
                "unsupported git manifest format `{}`",
                self.format
            )));
        }
        validate_safe_path_segment("org_id", &self.org_id)?;
        validate_safe_path_segment("environment_id", &self.environment_id)?;
        validate_safe_path_segment("repo_id", &self.repo_id)?;
        validate_ref_name(&self.head_ref)?;
        if let Some(parent) = &self.parent_manifest_sha256 {
            validate_sha256_hex("parent_manifest_sha256", parent)?;
        }
        for (ref_name, oid_hex) in &self.refs {
            validate_ref_name(ref_name)?;
            let parsed = GitOid::parse(self.hash_format, oid_hex).map_err(|err| {
                GitLakeError::Manifest(format!("invalid OID for ref `{ref_name}`: {err}"))
            })?;
            if parsed.is_zero() {
                return Err(GitLakeError::Manifest(format!(
                    "manifest ref `{ref_name}` must not point to zero OID"
                )));
            }
        }
        for layer in &self.layers {
            validate_layer_id_segment(&layer.layer_id)?;
            validate_sha256_hex("layer.whole_sha256", &layer.whole_sha256)?;
            let expected_path = format!(
                "git/{}/{}/{}/layers/L{}/{}.pack",
                self.org_id, self.environment_id, self.repo_id, layer.level, layer.layer_id
            );
            if layer.object_path != expected_path {
                return Err(GitLakeError::Manifest(format!(
                    "pack layer `{}` object_path `{}` does not match canonical path `{expected_path}`",
                    layer.layer_id, layer.object_path
                )));
            }
        }
        Ok(())
    }

    #[doc = " Locate an object's layer metadata and byte-range index entry, searching newest layers first."]
    #[must_use]
    pub fn find_object(&self, oid: &GitOid) -> Option<(&PackLayerMeta, &PackObjectEntry)> {
        let key = oid.as_str();
        for layer in self.layers.iter().rev() {
            if let Some(entry) = layer.index.entries.get(key) {
                return Some((layer, entry));
            }
        }
        None
    }

    #[doc = " Returns `true` if any active pack layer indexes `oid`."]
    #[must_use]
    pub fn contains_object(&self, oid: &GitOid) -> bool {
        self.find_object(oid).is_some()
    }

    #[doc = " Parse all stored ref entries into validated [`GitOid`] values."]
    pub fn parsed_refs(&self) -> Result<BTreeMap<String, GitOid>, GitLakeError> {
        let mut out = BTreeMap::new();
        for (name, oid_hex) in &self.refs {
            out.insert(name.clone(), GitOid::parse(self.hash_format, oid_hex)?);
        }
        Ok(out)
    }
}

#[doc = " A single requested ref transition submitted to [`PushPolicyJudge`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefUpdateIntent {
    #[doc = " Target reference name (for example `refs/heads/main`)."]
    pub ref_name: String,
    #[doc = " Previous OID expected by the client (zero OID for creation)."]
    pub old_oid: GitOid,
    #[doc = " Proposed new OID (zero OID for deletion)."]
    pub new_oid: GitOid,
}

#[doc = " Policy evaluation request constructed prior to writing pack layers or advancing refs."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushJudgmentRequest {
    #[doc = " Owning organization identifier."]
    pub org_id: String,
    #[doc = " Owning environment identifier."]
    pub environment_id: String,
    #[doc = " Repository identifier."]
    pub repo_id: String,
    #[doc = " Authenticated principal attempting the push."]
    pub actor: String,
    #[doc = " Atomic list of requested ref updates in this push."]
    pub updates: Vec<RefUpdateIntent>,
}

#[doc = " Decision returned by [`PushPolicyJudge`] for a push batch."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushPolicyDecision {
    #[doc = " Whether the push is permitted to mutate repository refs."]
    pub allowed: bool,
    #[doc = " Optional structured refusal code when `allowed` is `false`."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_code: Option<String>,
    #[doc = " Optional human-readable refusal explanation returned in Git `report-status`."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[doc = " Optional governance receipt hash recording the policy decision."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_hash: Option<String>,
}

impl PushPolicyDecision {
    #[doc = " Construct an allow verdict with an optional governance receipt digest."]
    #[must_use]
    pub const fn allow(receipt_hash: Option<String>) -> Self {
        Self {
            allowed: true,
            refusal_code: None,
            reason: None,
            receipt_hash,
        }
    }

    #[doc = " Construct a denial verdict carrying a refusal code and explanation."]
    #[must_use]
    pub fn deny(refusal_code: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            allowed: false,
            refusal_code: Some(refusal_code.into()),
            reason: Some(reason.into()),
            receipt_hash: None,
        }
    }
}

#[doc = " Governance hook evaluated before a `receive-pack` mutates refs or publishes pack layers."]
pub trait PushPolicyJudge: Send + Sync {
    #[doc = " Evaluate whether `req` is permitted to proceed atomically."]
    fn judge_push(&self, req: &PushJudgmentRequest) -> Result<PushPolicyDecision, GitLakeError>;
}

#[doc = " Permissive [`PushPolicyJudge`] allowing every push without restriction."]
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllPushPolicy;

impl PushPolicyJudge for AllowAllPushPolicy {
    fn judge_push(&self, _req: &PushJudgmentRequest) -> Result<PushPolicyDecision, GitLakeError> {
        Ok(PushPolicyDecision::allow(None))
    }
}

#[doc = " Result of handling a Smart HTTP `git-receive-pack` request."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivePackOutcome {
    #[doc = " Whether the ref updates were committed to the CAS manifest."]
    pub applied: bool,
    #[doc = " Repository manifest generation after processing the push."]
    pub generation: u64,
    #[doc = " Newly published L0 pack layer identifier, if any new objects were uploaded."]
    pub layer_id: Option<String>,
    #[doc = " Ref names updated when `applied` is `true`."]
    pub updated_refs: Vec<String>,
    #[doc = " Verdict produced by [`PushPolicyJudge`]."]
    pub decision: PushPolicyDecision,
    #[doc = " Wire-ready Git `report-status` `pkt-line` response body."]
    pub response_bytes: Vec<u8>,
}

#[doc = " Summary of an LSM compaction merging L0 pack layers into a single deduplicated L1 layer."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactionOutcome {
    #[doc = " Number of L0 layers merged and retired from the manifest."]
    pub compacted_layer_count: u64,
    #[doc = " Layer identifier of the newly published L1 pack layer."]
    pub new_layer_id: String,
    #[doc = " Number of unique objects written to the L1 pack layer."]
    pub object_count: u64,
    #[doc = " Total byte length of the new L1 pack layer."]
    pub total_bytes: u64,
    #[doc = " New CAS manifest generation after compaction."]
    pub generation: u64,
}

pub(super) fn validate_safe_path_segment(label: &str, value: &str) -> Result<(), GitLakeError> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value == "manifest.json"
        || value
            .chars()
            .any(|ch| ch == '/' || ch == '\\' || ch.is_control())
    {
        return Err(GitLakeError::Manifest(format!(
            "invalid `{label}` path segment `{value}`"
        )));
    }
    Ok(())
}

pub(super) fn validate_layer_id_segment(layer_id: &str) -> Result<(), GitLakeError> {
    if layer_id.is_empty()
        || !layer_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(GitLakeError::Manifest(format!(
            "invalid pack layer identifier `{layer_id}`"
        )));
    }
    Ok(())
}

pub(super) fn validate_sha256_hex(label: &str, digest: &str) -> Result<(), GitLakeError> {
    let valid = digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid {
        return Err(GitLakeError::Manifest(format!(
            "invalid SHA-256 hex digest in `{label}`"
        )));
    }
    Ok(())
}
