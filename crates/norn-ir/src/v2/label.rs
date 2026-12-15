//! Symbolic information-flow labels and the per-program IFC summary.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::core::ReadPath;
use super::idx::ValueId;
pub use super::integrity::IntegrityLevel;
use crate::entity_v2::object::{ObjectTypeName, PropertyId};
use crate::marking::MarkingId;

/// The reserved marking id and category: a marking under it stamps
/// [`IntegrityLevel::Untrusted`] on every value it labels instead of adding a
/// compartment, as `local_only` stamps residency.
pub const UNTRUSTED_MARKING: &str = "untrusted";

/// Whether a `norn.reveal` or `norn.declassify` grant on `marking` authorizes
/// a `Norn.endorse`: `marking` is [`UNTRUSTED_MARKING`] or a descendant.
#[must_use]
pub fn grants_endorse(marking: &str) -> bool {
    marking
        .strip_prefix(UNTRUSTED_MARKING)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// A concrete label on four axes: classification level, markings (the first
/// 64 interned as `bits`, the rest by id in `overflow`), whether the value
/// may leave its cell, and its integrity.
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
    #[serde(default, skip_serializing_if = "trusted")]
    pub integrity: IntegrityLevel,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes the field by reference"
)]
const fn trusted(level: &IntegrityLevel) -> bool {
    matches!(level, IntegrityLevel::Trusted)
}

/// A label resolved at commit time, tagged by `kind`.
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
    /// The markings of the row `path` reads.
    RowMarkings {
        path: ReadPath,
    },
    /// The markings of the links `path` traverses.
    LinkMarkings {
        path: ReadPath,
    },
    /// The least upper bound of `parts`.
    Join {
        parts: Vec<LabelExpr>,
    },
    /// `label` with its integrity raised to trusted by an approved
    /// [`super::core::Op::Endorse`]; every other axis is kept.
    Endorsed {
        label: Box<LabelExpr>,
    },
}

/// A read that steers control flow at `guard`, so it taints every later write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImplicitRead {
    pub guard: ValueId,
    pub label: LabelExpr,
}

/// A [`super::core::Op::Declassify`] and the labels it lowers between.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclassifySite {
    pub at: ValueId,
    pub rule: String,
    pub from: LabelExpr,
    pub to: LabelSet,
}

/// The boundary an endorsement rule names: the dual of a declassification
/// rule. The checker and kernel verify the rule's canonical name and the
/// action's endorse grant, not the boundary's evidence itself.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum EndorsementBoundary {
    /// The author vouches that a schema or law validation ran on the value.
    Schema,
    /// The author vouches that a signature check ran over the value.
    Signature,
    /// The author vouches that a human approved the value; no approval record
    /// is read or checked.
    Approval,
}

/// A [`super::core::Op::Endorse`], the boundary that vouches for it and the
/// label it raises to trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EndorseSite {
    pub at: ValueId,
    pub rule: String,
    pub boundary: EndorsementBoundary,
    pub from: LabelExpr,
}

/// One written property and the label of the value written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WriteSite {
    pub object_type: ObjectTypeName,
    pub property: PropertyId,
    pub value: ValueId,
    pub label: LabelExpr,
}

/// The IFC summary of one program: the commit's program-counter label, the
/// label of the write set's shape, and every write, implicit read,
/// declassification and endorsement.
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

/// Whether a per-row result depends only on its own row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RowIndependence {
    Proven,
    Dependent,
    Unknown,
}

/// Confidential atomic outcome markings for a typed v2 action.
///
/// When empty (the default), the action's commit-versus-refusal outcome is a
/// public sink. When non-empty, the listed markings protect the commit/refusal
/// bit: uncleared callers receive a uniform opaque acknowledgement while
/// cleared principals observe the true outcome and affected state.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ConfidentialOutcome(pub Vec<MarkingId>);

impl ConfidentialOutcome {
    /// Whether this action declares a confidential outcome sink.
    #[must_use]
    pub const fn is_confidential(&self) -> bool {
        !self.0.is_empty()
    }

    /// The markings protecting the commit-versus-refusal bit.
    #[must_use]
    pub fn markings(&self) -> &[MarkingId] {
        &self.0
    }
}
