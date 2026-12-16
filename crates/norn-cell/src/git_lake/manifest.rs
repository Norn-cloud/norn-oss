use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::GitLakeError;
use super::hash::{GitHashFormat, GitOid, sha256_hex};
use super::pack::{PackLayerIndex, PackObjectEntry};
use super::pktline::validate_ref_name;

pub const GIT_MANIFEST_FORMAT: &str = "norn.git.manifest/1";

pub const DEFAULT_HEAD_REF: &str = "refs/heads/main";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackLayerMeta {
    pub layer_id: String,
    pub level: u8,
    pub object_path: String,
    pub whole_sha256: String,
    pub total_bytes: u64,
    pub object_count: u64,
    pub index: PackLayerIndex,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitRepoManifest {
    pub format: String,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_manifest_sha256: Option<String>,
    pub org_id: String,
    pub environment_id: String,
    pub repo_id: String,
    pub hash_format: GitHashFormat,
    pub head_ref: String,
    pub refs: BTreeMap<String, String>,
    pub layers: Vec<PackLayerMeta>,
}

impl GitRepoManifest {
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

    pub fn canonical_bytes(&self) -> Result<Vec<u8>, GitLakeError> {
        let json = crate::codec::canonical_json(self)
            .map_err(|err| GitLakeError::Manifest(err.to_string()))?;
        Ok(json.into_bytes())
    }

    pub fn sha256(&self) -> Result<String, GitLakeError> {
        Ok(sha256_hex(&self.canonical_bytes()?))
    }

    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, GitLakeError> {
        let manifest: Self = serde_json::from_slice(bytes)?;
        manifest.validate()?;
        Ok(manifest)
    }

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

    #[must_use]
    pub fn contains_object(&self, oid: &GitOid) -> bool {
        self.find_object(oid).is_some()
    }

    pub fn parsed_refs(&self) -> Result<BTreeMap<String, GitOid>, GitLakeError> {
        let mut out = BTreeMap::new();
        for (name, oid_hex) in &self.refs {
            out.insert(name.clone(), GitOid::parse(self.hash_format, oid_hex)?);
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefUpdateIntent {
    pub ref_name: String,
    pub old_oid: GitOid,
    pub new_oid: GitOid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushJudgmentRequest {
    pub org_id: String,
    pub environment_id: String,
    pub repo_id: String,
    pub actor: String,
    pub updates: Vec<RefUpdateIntent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushPolicyDecision {
    pub allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_hash: Option<String>,
}

impl PushPolicyDecision {
    #[must_use]
    pub const fn allow(receipt_hash: Option<String>) -> Self {
        Self {
            allowed: true,
            refusal_code: None,
            reason: None,
            receipt_hash,
        }
    }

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

pub trait PushPolicyJudge: Send + Sync {
    fn judge_push(&self, req: &PushJudgmentRequest) -> Result<PushPolicyDecision, GitLakeError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllPushPolicy;

impl PushPolicyJudge for AllowAllPushPolicy {
    fn judge_push(&self, _req: &PushJudgmentRequest) -> Result<PushPolicyDecision, GitLakeError> {
        Ok(PushPolicyDecision::allow(None))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivePackOutcome {
    pub applied: bool,
    pub generation: u64,
    pub layer_id: Option<String>,
    pub updated_refs: Vec<String>,
    pub decision: PushPolicyDecision,
    pub response_bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactionOutcome {
    pub compacted_layer_count: u64,
    pub new_layer_id: String,
    pub object_count: u64,
    pub total_bytes: u64,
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
