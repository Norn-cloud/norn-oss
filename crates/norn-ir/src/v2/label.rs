use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::core::ReadPath;
use super::idx::ValueId;
pub use super::integrity::IntegrityLevel;
use crate::entity_v2::object::{ObjectTypeName, PropertyId};
use crate::marking::MarkingId;

pub const UNTRUSTED_MARKING: &str = "untrusted";

#[must_use]
pub fn grants_endorse(marking: &str) -> bool {
    marking
        .strip_prefix(UNTRUSTED_MARKING)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

#[doc = " A concrete label on four axes: classification level, markings (the first"]
#[doc = " 64 interned as `bits`, the rest by id in `overflow`), whether the value"]
#[doc = " may leave its cell, and its integrity."]
#[derive(
    Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LabelSet {
    pub level: u8,
    pub bits: u64,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub overflow: BTreeSet<MarkingId>,
    pub local_only: bool,
    #[serde(default = "default_untrusted_integrity")]
    pub integrity: IntegrityLevel,
}

const fn default_untrusted_integrity() -> IntegrityLevel {
    IntegrityLevel::Untrusted
}

impl LabelSet {
    #[must_use]
    pub const fn bottom_trusted() -> Self {
        Self {
            level: 0,
            bits: 0,
            overflow: BTreeSet::new(),
            local_only: false,
            integrity: IntegrityLevel::Trusted,
        }
    }

    #[must_use]
    pub const fn public_untrusted() -> Self {
        Self {
            level: 0,
            bits: 0,
            overflow: BTreeSet::new(),
            local_only: false,
            integrity: IntegrityLevel::Untrusted,
        }
    }
}

#[doc = " A label resolved at commit time, tagged by `kind`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum LabelExpr {
    Static {
        label: LabelSet,
    },
    #[doc = " The markings of the row `path` reads."]
    RowMarkings {
        path: ReadPath,
    },
    #[doc = " The markings of the links `path` traverses."]
    LinkMarkings {
        path: ReadPath,
    },
    #[doc = " The least upper bound of `parts`."]
    Join {
        parts: Vec<LabelExpr>,
    },
    #[doc = " `label` with its integrity raised to trusted by an approved"]
    #[doc = " [`super::core::Op::Endorse`]; every other axis is kept."]
    Endorsed {
        label: Box<LabelExpr>,
    },
}

#[doc = " A read that steers control flow at `guard`, so it taints every later write."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImplicitRead {
    pub guard: ValueId,
    pub label: LabelExpr,
}

#[doc = " A [`super::core::Op::Declassify`] and the labels it lowers between."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclassifySite {
    pub at: ValueId,
    pub rule: String,
    pub from: LabelExpr,
    pub to: LabelSet,
}

#[doc = " The boundary an endorsement rule names: the dual of a declassification"]
#[doc = " rule. The checker and kernel verify the rule's canonical name and the"]
#[doc = " action's endorse grant, not the boundary's evidence itself."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum EndorsementBoundary {
    #[doc = " The author vouches that a schema or law validation ran on the value."]
    Schema,
    #[doc = " The author vouches that a signature check ran over the value."]
    Signature,
    #[doc = " The author vouches that a human approved the value; no approval record"]
    #[doc = " is read or checked."]
    Approval,
}

#[doc = " A [`super::core::Op::Endorse`], the boundary that vouches for it and the"]
#[doc = " label it raises to trusted."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EndorseSite {
    pub at: ValueId,
    pub rule: String,
    pub boundary: EndorsementBoundary,
    pub from: LabelExpr,
}

#[doc = " One written property and the label of the value written."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WriteSite {
    pub object_type: ObjectTypeName,
    pub property: PropertyId,
    pub value: ValueId,
    pub label: LabelExpr,
}

#[doc = " The IFC summary of one program: the commit's program-counter label, the"]
#[doc = " label of the write set's shape, and every write, implicit read,"]
#[doc = " declassification and endorsement."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IfcSummary {
    pub commit_pc: LabelExpr,
    pub write_set_pc: LabelExpr,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<WriteSite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implicit_reads: Vec<ImplicitRead>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declassify: Vec<DeclassifySite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endorse: Vec<EndorseSite>,
}

#[doc = " Whether a per-row result depends only on its own row."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RowIndependence {
    Proven,
    Dependent,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfidentialOutcomeParse {
    Absent,
    Valid(ConfidentialOutcome),
    Invalid(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct ConfidentialOutcome {
    markings: Vec<MarkingId>,
}

impl<'de> Deserialize<'de> for ConfidentialOutcome {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let markings = Vec::<MarkingId>::deserialize(deserializer)?;
        Self::try_new(markings).map_err(serde::de::Error::custom)
    }
}

impl ConfidentialOutcome {
    pub fn try_new(markings: Vec<MarkingId>) -> Result<Self, &'static str> {
        if markings.is_empty() {
            return Err("confidentialOutcome must carry at least one non-public marking");
        }
        if markings.iter().any(|id| id.as_str().trim().is_empty()) {
            return Err("confidentialOutcome markings must be non-empty strings");
        }
        Ok(Self { markings })
    }

    #[must_use]
    pub fn parse_json_value(raw: Option<&crate::JsonValue>) -> ConfidentialOutcomeParse {
        let Some(raw) = raw else {
            return ConfidentialOutcomeParse::Absent;
        };
        if matches!(raw, crate::JsonValue::Null) {
            return ConfidentialOutcomeParse::Absent;
        }
        let crate::JsonValue::Array(items) = raw else {
            return ConfidentialOutcomeParse::Invalid(
                "confidentialOutcome must be an array of marking ids",
            );
        };
        if items.is_empty() {
            return ConfidentialOutcomeParse::Invalid(
                "confidentialOutcome must carry at least one non-public marking",
            );
        }
        let mut markings = Vec::with_capacity(items.len());
        for item in items {
            let crate::JsonValue::String(id) = item else {
                return ConfidentialOutcomeParse::Invalid(
                    "confidentialOutcome markings must be non-empty strings",
                );
            };
            if id.trim().is_empty() {
                return ConfidentialOutcomeParse::Invalid(
                    "confidentialOutcome markings must be non-empty strings",
                );
            }
            markings.push(MarkingId(id.clone()));
        }
        ConfidentialOutcomeParse::Valid(Self { markings })
    }

    #[must_use]
    pub fn parse_serde_value(raw: Option<&serde_json::Value>) -> ConfidentialOutcomeParse {
        let Some(raw) = raw else {
            return ConfidentialOutcomeParse::Absent;
        };
        if raw.is_null() {
            return ConfidentialOutcomeParse::Absent;
        }
        let Some(items) = raw.as_array() else {
            return ConfidentialOutcomeParse::Invalid(
                "confidentialOutcome must be an array of marking ids",
            );
        };
        if items.is_empty() {
            return ConfidentialOutcomeParse::Invalid(
                "confidentialOutcome must carry at least one non-public marking",
            );
        }
        let mut markings = Vec::with_capacity(items.len());
        for item in items {
            let Some(id) = item.as_str() else {
                return ConfidentialOutcomeParse::Invalid(
                    "confidentialOutcome markings must be non-empty strings",
                );
            };
            if id.trim().is_empty() {
                return ConfidentialOutcomeParse::Invalid(
                    "confidentialOutcome markings must be non-empty strings",
                );
            }
            markings.push(MarkingId(id.to_owned()));
        }
        ConfidentialOutcomeParse::Valid(Self { markings })
    }

    #[must_use]
    pub const fn is_confidential(&self) -> bool {
        !self.markings.is_empty()
    }

    #[must_use]
    pub fn markings(&self) -> &[MarkingId] {
        &self.markings
    }
}
