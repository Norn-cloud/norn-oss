use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::MarkingId;

pub const MIN_FRESHNESS_TTL_MS: u64 = 1;

pub const MAX_FRESHNESS_TTL_MS: u64 = 604_800_000;

pub const PUBLIC_AUDIENCE_TOKENS: [&str; 9] = [
    "*",
    "all",
    "allauthenticatedusers",
    "allusers",
    "anonymous",
    "anyone",
    "domain",
    "everyone",
    "public",
];

#[must_use]
pub fn valid_external_id(id: &str) -> bool {
    valid_sensitivity_label(id)
        && !PUBLIC_AUDIENCE_TOKENS
            .iter()
            .any(|token| token.eq_ignore_ascii_case(id))
}

#[must_use]
pub fn valid_sensitivity_label(label: &str) -> bool {
    !label.is_empty() && label.trim() == label && !label.chars().any(|c| c.is_control() || c == '"')
}

#[must_use]
pub const fn freshness_ttl_in_bounds(ttl_ms: u64) -> bool {
    ttl_ms >= MIN_FRESHNESS_TTL_MS && ttl_ms <= MAX_FRESHNESS_TTL_MS
}

#[doc = " The declared source-ACL mirror of one connector mapping. Field names are"]
#[doc = " fields of `dataset` in the bound source schema."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceAclMapping {
    #[doc = " Tenant-scoped connector id; external ids resolve only as"]
    #[doc = " `(connectorId, externalId)` pairs."]
    pub connector_id: String,
    #[doc = " Exact source system name (for example the vendor product)."]
    pub source_system: String,
    #[doc = " The source dataset whose records carry the ACL fields."]
    pub dataset: String,
    #[doc = " Maximum age of a synced ACL before its grants are quarantined."]
    pub freshness_ttl_ms: u64,
    #[doc = " Field holding the source object id."]
    pub source_object_id_field: String,
    #[doc = " Field holding the source ACL version."]
    pub acl_version_field: String,
    #[doc = " Field holding the ACL sync time in epoch milliseconds."]
    pub synced_at_field: String,
    #[doc = " Fields listing external owners (read, write, and own)."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owner_fields: Vec<String>,
    #[doc = " Fields listing external readers."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reader_fields: Vec<String>,
    #[doc = " Fields listing external writers (read and write)."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writer_fields: Vec<String>,
    #[doc = " Fields listing containing source groups (channel, folder, team)"]
    #[doc = " whose current membership bounds visibility."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_fields: Vec<String>,
    #[doc = " Fields listing source sensitivity labels."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sensitivity_fields: Vec<String>,
    #[doc = " Reviewed bindings from external principals and groups to Norn ones."]
    pub bindings: Vec<ExternalPrincipalBinding>,
    #[doc = " Reviewed bindings from source sensitivity labels to Norn markings."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markings: Vec<SensitivityMarkingBinding>,
}

#[doc = " Whether an external id names one principal or a group of principals."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ExternalSubjectKind {
    #[doc = " One source account, bound to one Norn principal."]
    Principal,
    #[doc = " One source group, bound to one Norn group."]
    Group,
}

#[doc = " One reviewer-approved binding of an external subject to a Norn subject."]
#[doc = " No email, username, or display-name inference is permitted."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalPrincipalBinding {
    #[doc = " Exact external id, compared without normalization."]
    pub external_id: String,
    #[doc = " Principal or group."]
    pub kind: ExternalSubjectKind,
    #[doc = " Canonical Norn principal or group key."]
    pub norn_key: String,
    #[doc = " Review evidence for this binding."]
    pub evidence: String,
}

#[doc = " One reviewer-approved binding of a source sensitivity label to a marking."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SensitivityMarkingBinding {
    #[doc = " Exact source label."]
    pub label: String,
    #[doc = " The Norn marking every reader of a labelled record must clear."]
    pub marking: MarkingId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceAclEnvelope {
    pub connector_id: String,
    pub source_system: String,
    pub source_object_id: String,
    pub acl_version: String,
    pub synced_at_ms: u64,
    pub freshness_ttl_ms: u64,
    #[serde(default)]
    pub owners: Vec<String>,
    #[serde(default)]
    pub readers: Vec<String>,
    #[serde(default)]
    pub writers: Vec<String>,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub sensitivity_markings: Vec<String>,
}
