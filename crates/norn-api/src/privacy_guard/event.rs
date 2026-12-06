use serde::{Deserialize, Serialize};

use super::NornGuardSource;

/// One token's entry in the cell-held map (inside the receipt event).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Entry {
    pub(super) token: String,
    pub(super) kind: String,
    pub(super) label: String,
    pub(super) source: NornGuardSource,
    #[serde(flatten)]
    pub(super) field: GuardedField,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) version: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) markings: Vec<String>,
    /// A detected literal, kept in the cell for its author's restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) literal: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GuardedField {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) object_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) property: Option<String>,
}

/// The `privacy.guarded` receipt event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Guarded {
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) actor: String,
    pub(super) purpose: String,
    pub(super) safe_prompt: String,
    pub(super) tokens: Vec<Entry>,
    pub(super) withheld: Vec<String>,
}
