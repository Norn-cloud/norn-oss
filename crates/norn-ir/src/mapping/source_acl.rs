//! Source-ACL mirroring contracts: how a connector mapping declares the
//! source system's access-control metadata beside its ontology maps, and the
//! per-object envelope that ingest attaches to each mirrored record.
//!
//! Mirroring is fail-closed and only ever narrows access. `norn-authz`
//! intersects the mirrored source ACL with Norn's own ontology, field, and
//! marking authorization (`EffectiveAccess = MappedSourceACL ∩
//! NornOntologyAuthz`): an unknown, malformed, unmapped, stale, or revoked
//! source ACL denies, and nothing in this contract can fall back to public or
//! tenant-wide visibility.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::MarkingId;

/// Smallest admitted `freshnessTtlMs`: a zero TTL could never be fresh.
pub const MIN_FRESHNESS_TTL_MS: u64 = 1;

/// Largest admitted `freshnessTtlMs` (seven days). A longer TTL would keep
/// revoked source grants alive past any reasonable delta-sync lag.
pub const MAX_FRESHNESS_TTL_MS: u64 = 604_800_000;

/// Source ACL tokens that denote public, anonymous, or tenant-wide audiences.
/// They are never bindable and never resolve: mirroring cannot widen a record
/// to everyone. Compared ASCII case-insensitively.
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

/// Whether `id` is an exact, bindable external principal or group
/// identifier: a [`valid_sensitivity_label`] that is not a public-audience
/// token.
#[must_use]
pub fn valid_external_id(id: &str) -> bool {
    valid_sensitivity_label(id)
        && !PUBLIC_AUDIENCE_TOKENS
            .iter()
            .any(|token| token.eq_ignore_ascii_case(id))
}

/// Whether `label` is an exact source sensitivity label: non-empty, already
/// trimmed, and free of control characters and quotes. A label may share a
/// public-audience token's name (Purview ships `Public`): a label only ever
/// adds a required marking, so it can never widen access.
#[must_use]
pub fn valid_sensitivity_label(label: &str) -> bool {
    !label.is_empty() && label.trim() == label && !label.chars().any(|c| c.is_control() || c == '"')
}

/// Whether a declared freshness TTL lies within the admitted bounds.
#[must_use]
pub const fn freshness_ttl_in_bounds(ttl_ms: u64) -> bool {
    ttl_ms >= MIN_FRESHNESS_TTL_MS && ttl_ms <= MAX_FRESHNESS_TTL_MS
}

/// The declared source-ACL mirror of one connector mapping. Field names are
/// fields of `dataset` in the bound source schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceAclMapping {
    /// Tenant-scoped connector id; external ids resolve only as
    /// `(connectorId, externalId)` pairs.
    pub connector_id: String,
    /// Exact source system name (for example the vendor product).
    pub source_system: String,
    /// The source dataset whose records carry the ACL fields.
    pub dataset: String,
    /// Maximum age of a synced ACL before its grants are quarantined.
    pub freshness_ttl_ms: u64,
    /// Field holding the source object id.
    pub source_object_id_field: String,
    /// Field holding the source ACL version.
    pub acl_version_field: String,
    /// Field holding the ACL sync time in epoch milliseconds.
    pub synced_at_field: String,
    /// Fields listing external owners (read, write, and own).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owner_fields: Vec<String>,
    /// Fields listing external readers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reader_fields: Vec<String>,
    /// Fields listing external writers (read and write).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writer_fields: Vec<String>,
    /// Fields listing containing source groups (channel, folder, team)
    /// whose current membership bounds visibility.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_fields: Vec<String>,
    /// Fields listing source sensitivity labels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sensitivity_fields: Vec<String>,
    /// Reviewed bindings from external principals and groups to Norn ones.
    pub bindings: Vec<ExternalPrincipalBinding>,
    /// Reviewed bindings from source sensitivity labels to Norn markings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markings: Vec<SensitivityMarkingBinding>,
}

/// Whether an external id names one principal or a group of principals.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ExternalSubjectKind {
    /// One source account, bound to one Norn principal.
    Principal,
    /// One source group, bound to one Norn group.
    Group,
}

/// One reviewer-approved binding of an external subject to a Norn subject.
/// No email, username, or display-name inference is permitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalPrincipalBinding {
    /// Exact external id, compared without normalization.
    pub external_id: String,
    /// Principal or group.
    pub kind: ExternalSubjectKind,
    /// Canonical Norn principal or group key.
    pub norn_key: String,
    /// Review evidence for this binding.
    pub evidence: String,
}

/// One reviewer-approved binding of a source sensitivity label to a marking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SensitivityMarkingBinding {
    /// Exact source label.
    pub label: String,
    /// The Norn marking every reader of a labelled record must clear.
    pub marking: MarkingId,
}

/// The mirrored ACL of one ingested source object, as of one sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceAclEnvelope {
    /// Connector the ACL was synced through.
    pub connector_id: String,
    /// Source system name.
    pub source_system: String,
    /// Source object id.
    pub source_object_id: String,
    /// Source ACL version.
    pub acl_version: String,
    /// Sync time in epoch milliseconds.
    pub synced_at_ms: u64,
    /// Freshness bound in milliseconds.
    pub freshness_ttl_ms: u64,
    /// External owners.
    #[serde(default)]
    pub owners: Vec<String>,
    /// External readers.
    #[serde(default)]
    pub readers: Vec<String>,
    /// External writers.
    #[serde(default)]
    pub writers: Vec<String>,
    /// Containing external groups bounding visibility.
    #[serde(default)]
    pub groups: Vec<String>,
    /// Source sensitivity labels.
    #[serde(default)]
    pub sensitivity_markings: Vec<String>,
}
