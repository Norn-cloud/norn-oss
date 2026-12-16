#![doc = " Source-ACL mirroring contracts: how a connector mapping declares the"]
#![doc = " source system's access-control metadata beside its ontology maps, and the"]
#![doc = " per-object envelope that ingest attaches to each mirrored record."]
#![doc = ""]
#![doc = " Mirroring is fail-closed and only ever narrows access. `norn-authz`"]
#![doc = " intersects the mirrored source ACL with Norn's own ontology, field, and"]
#![doc = " marking authorization (`EffectiveAccess = MappedSourceACL ∩"]
#![doc = " NornOntologyAuthz`): an unknown, malformed, unmapped, stale, or revoked"]
#![doc = " source ACL denies, and nothing in this contract can fall back to public or"]
#![doc = " tenant-wide visibility."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::MarkingId;

#[doc = " Smallest admitted `freshnessTtlMs`: a zero TTL could never be fresh."]
pub const MIN_FRESHNESS_TTL_MS: u64 = 1;

#[doc = " Largest admitted `freshnessTtlMs` (seven days). A longer TTL would keep"]
#[doc = " revoked source grants alive past any reasonable delta-sync lag."]
pub const MAX_FRESHNESS_TTL_MS: u64 = 604_800_000;

#[doc = " Source ACL tokens that denote public, anonymous, or tenant-wide audiences."]
#[doc = " They are never bindable and never resolve: mirroring cannot widen a record"]
#[doc = " to everyone. Compared ASCII case-insensitively."]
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

#[doc = " Whether `id` is an exact, bindable external principal or group"]
#[doc = " identifier: a [`valid_sensitivity_label`] that is not a public-audience"]
#[doc = " token."]
#[must_use]
pub fn valid_external_id(id: &str) -> bool {
    valid_sensitivity_label(id)
        && !PUBLIC_AUDIENCE_TOKENS
            .iter()
            .any(|token| token.eq_ignore_ascii_case(id))
}

#[doc = " Whether `label` is an exact source sensitivity label: non-empty, already"]
#[doc = " trimmed, and free of control characters and quotes. A label may share a"]
#[doc = " public-audience token's name (Purview ships `Public`): a label only ever"]
#[doc = " adds a required marking, so it can never widen access."]
#[must_use]
pub fn valid_sensitivity_label(label: &str) -> bool {
    !label.is_empty() && label.trim() == label && !label.chars().any(|c| c.is_control() || c == '"')
}

#[doc = " Whether a declared freshness TTL lies within the admitted bounds."]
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

#[doc = " The mirrored ACL of one ingested source object, as of one sync."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceAclEnvelope {
    #[doc = " Connector the ACL was synced through."]
    pub connector_id: String,
    #[doc = " Source system name."]
    pub source_system: String,
    #[doc = " Source object id."]
    pub source_object_id: String,
    #[doc = " Source ACL version."]
    pub acl_version: String,
    #[doc = " Sync time in epoch milliseconds."]
    pub synced_at_ms: u64,
    #[doc = " Freshness bound in milliseconds."]
    pub freshness_ttl_ms: u64,
    #[doc = " External owners."]
    #[serde(default)]
    pub owners: Vec<String>,
    #[doc = " External readers."]
    #[serde(default)]
    pub readers: Vec<String>,
    #[doc = " External writers."]
    #[serde(default)]
    pub writers: Vec<String>,
    #[doc = " Containing external groups bounding visibility."]
    #[serde(default)]
    pub groups: Vec<String>,
    #[doc = " Source sensitivity labels."]
    #[serde(default)]
    pub sensitivity_markings: Vec<String>,
}
