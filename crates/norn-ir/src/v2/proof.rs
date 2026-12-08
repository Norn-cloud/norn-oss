//! Proof certificates, outcomes, source origins and the diagnostic witnesses
//! every v2 finding carries.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::claims::ClaimRefusal;
use super::core::{Literal, ReadPath};
use super::idx::{ArmId, DagNodeId, TableId, ValueId};
use super::label::{LabelExpr, LabelSet, RowIndependence};
use super::matching::Pat;

/// A checkable certificate, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Certificate {
    /// Farkas multipliers, one reduced `p/q` per hypothesis, whose combination
    /// of the linear real hypotheses is `0 < 0`.
    FarkasLra { multipliers: Vec<String> },
    /// Every one of `cases` finite cases was checked.
    FiniteEnumeration { cases: u64 },
    /// A proof object an external kernel replays.
    ExternalKernel { kernel: String, digest: String },
}

/// The result of one proof obligation, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ProofOutcome {
    Proved { certificate: Certificate },
    Refuted { witness: Box<DiagnosticWitness> },
    Unknown { reason: String },
}

/// Where one canonical node came from in its authored source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceSpan {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

/// Source provenance keyed by canonical node or binding path. Out of band:
/// never part of an artifact's hashed bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct OriginMap {
    pub spans: BTreeMap<String, SourceSpan>,
}

/// The evidence behind one v2 finding, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DiagnosticWitness {
    /// An uncovered row of a match table.
    MissingMatchPattern {
        table: TableId,
        row: Vec<Pat>,
    },
    /// An arm the earlier arms already cover.
    RedundantMatchArm {
        table: TableId,
        arm: ArmId,
        covered_by: Vec<ArmId>,
    },
    /// A flow from `source` through `path` into a sink labelled `sink`.
    IfcFlowPath {
        source: LabelExpr,
        path: Vec<ValueId>,
        sink: LabelSet,
    },
    /// A per-row result that reads another row.
    RowDependency {
        path: ReadPath,
        independence: RowIndependence,
    },
    ClaimViolation {
        refusal: ClaimRefusal,
    },
    /// An assignment under which a law fails at `node`.
    LawCounterexample {
        law: String,
        node: DagNodeId,
        assignment: BTreeMap<String, Literal>,
    },
}
