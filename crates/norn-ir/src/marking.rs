use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::marking_core::{MaskPolicyCore, join_strongest, mask_strength, mask_weakened_by};

pub const MARKING_ID_PATTERN: &str = r"^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$";

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum EffectiveMarkingMode {
    #[default]
    Full,
    AsSaved,
}

#[doc = " Stable identity of a data marking."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct MarkingId(#[schemars(regex(pattern = MARKING_ID_PATTERN))] pub String);

impl MarkingId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[doc = " Relative sensitivity of a marking."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum MarkingSeverity {
    #[doc = " Lower-risk internal classification."]
    Low,
    #[doc = " Sensitive data that needs routine protection."]
    Moderate,
    #[doc = " High-impact data that should be tightly restricted."]
    High,
    #[doc = " The strongest sensitivity level."]
    Critical,
}

#[doc = " The projection applied when a principal lacks `reveal` for a marking."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum MaskPolicy {
    #[doc = " Replace the value with a redaction marker."]
    Redacted {},
    #[doc = " Keep only the final `count` characters."]
    LastN {
        #[doc = " Number of trailing characters to retain; must be greater than zero."]
        #[serde(deserialize_with = "crate::members::deserialize_u32")]
        count: u32,
    },
    #[doc = " Replace the value with JSON null."]
    Null {},
    #[doc = " Replace the value with a stable pseudonym such as `Customer #K3V9MQ7T2A`."]
    #[doc = " It is a keyed hash of the cell's secret, `subject` and the value, so"]
    #[doc = " equal values keep equal pseudonyms (joins and counts still hold) and"]
    #[doc = " it cannot be reversed without the cell."]
    Pseudonym {
        #[doc = " What the value identifies (for example `Customer`); fields that"]
        #[doc = " share a subject share pseudonyms."]
        subject: String,
    },
    #[doc = " Leave the property out of the document altogether."]
    Refuse {},
}

impl MaskPolicy {
    #[must_use]
    const fn to_core_tagged(&self, pseudonym_tag: u32) -> MaskPolicyCore {
        match self {
            Self::LastN { count } => MaskPolicyCore::LastN(*count),
            Self::Pseudonym { .. } => MaskPolicyCore::Pseudonym(pseudonym_tag),
            Self::Redacted {} => MaskPolicyCore::Redacted,
            Self::Null {} => MaskPolicyCore::Null,
            Self::Refuse {} => MaskPolicyCore::Refuse,
        }
    }

    #[must_use]
    const fn to_core(&self) -> MaskPolicyCore {
        self.to_core_tagged(0)
    }

    #[must_use]
    pub const fn strength(&self) -> u8 {
        mask_strength(self.to_core())
    }

    #[must_use]
    pub const fn weakened_by(&self, candidate: &Self) -> bool {
        mask_weakened_by(self.to_core(), candidate.to_core())
    }

    #[must_use]
    pub const fn strongest<'a>(&'a self, other: &'a Self) -> &'a Self {
        let first = self.to_core_tagged(0);
        let second = other.to_core_tagged(1);
        let chosen = join_strongest(first, second);
        if matches!(
            (first, chosen),
            (MaskPolicyCore::LastN(a), MaskPolicyCore::LastN(b)) if a == b
        ) || matches!(
            (first, chosen),
            (MaskPolicyCore::Pseudonym(a), MaskPolicyCore::Pseudonym(b)) if a == b
        ) || matches!(
            (first, chosen),
            (MaskPolicyCore::Redacted, MaskPolicyCore::Redacted)
                | (MaskPolicyCore::Null, MaskPolicyCore::Null)
                | (MaskPolicyCore::Refuse, MaskPolicyCore::Refuse)
        ) {
            self
        } else {
            other
        }
    }
}

#[doc = " A declared classification and its read projection policy."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MarkingIr {
    #[doc = " Stable id used by definitions and `reveal` grants."]
    pub id: MarkingId,
    #[doc = " Human-readable name."]
    pub label: String,
    #[doc = " Relative sensitivity of the data."]
    pub severity: MarkingSeverity,
    #[doc = " Tenant-defined category path (for example `pii` or `confidential`)."]
    #[schemars(regex(pattern = MARKING_ID_PATTERN))]
    pub category: String,
    #[doc = " Read projection used when the principal cannot reveal this marking."]
    pub mask: MaskPolicy,
}
