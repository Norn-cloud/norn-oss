#![doc = " Proof certificates, outcomes, source origins and the diagnostic witnesses"]
#![doc = " every v2 finding carries."]

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::claims::ClaimRefusal;
use super::core::{Literal, ReadPath};
use super::idx::{ArmId, DagNodeId, TableId, ValueId};
use super::label::{LabelExpr, LabelSet, RowIndependence};
use super::matching::Pat;

#[doc = " A checkable certificate, tagged by `kind`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Certificate {
    #[doc = " Farkas multipliers, one reduced `p/q` per hypothesis, whose combination"]
    #[doc = " of the linear real hypotheses is `0 < 0`."]
    FarkasLra { multipliers: Vec<String> },
    #[doc = " Every one of `cases` finite cases was checked."]
    FiniteEnumeration { cases: u64 },
    #[doc = " A proof object an external kernel replays."]
    ExternalKernel { kernel: String, digest: String },
}

#[doc = " The result of one proof obligation, tagged by `kind`."]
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

#[doc = " Where one canonical node came from in its authored source."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceSpan {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

#[doc = " Source provenance keyed by canonical node or binding path. Out of band:"]
#[doc = " never part of an artifact's hashed bytes."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct OriginMap {
    pub spans: BTreeMap<String, SourceSpan>,
}

#[doc = " The evidence behind one v2 finding, tagged by `kind`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DiagnosticWitness {
    #[doc = " An uncovered row of a match table."]
    MissingMatchPattern {
        table: TableId,
        row: Vec<Pat>,
    },
    #[doc = " An arm the earlier arms already cover."]
    RedundantMatchArm {
        table: TableId,
        arm: ArmId,
        covered_by: Vec<ArmId>,
    },
    #[doc = " A flow from `source` through `path` into a sink labelled `sink`."]
    IfcFlowPath {
        source: LabelExpr,
        path: Vec<ValueId>,
        sink: LabelSet,
    },
    #[doc = " A per-row result that reads another row."]
    RowDependency {
        path: ReadPath,
        independence: RowIndependence,
    },
    ClaimViolation {
        refusal: ClaimRefusal,
    },
    #[doc = " An assignment under which a law fails at `node`."]
    LawCounterexample {
        law: String,
        node: DagNodeId,
        assignment: BTreeMap<String, Literal>,
    },
}
