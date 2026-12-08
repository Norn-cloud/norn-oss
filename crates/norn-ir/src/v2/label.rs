//! Symbolic information-flow labels and the per-program IFC summary.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::core::ReadPath;
use super::idx::ValueId;
use crate::entity_v2::object::{ObjectTypeName, PropertyId};
use crate::marking::MarkingId;

/// A concrete label on three axes: classification level, markings (the first
/// 64 interned as `bits`, the rest by id in `overflow`), and whether the value
/// may leave its cell.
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
/// label of the write set's shape, and every write, implicit read and
/// declassification.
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
}

/// Whether a per-row result depends only on its own row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RowIndependence {
    Proven,
    Dependent,
    Unknown,
}
