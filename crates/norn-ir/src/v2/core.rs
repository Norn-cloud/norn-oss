//! The typed A-normal-form core program a v2 rule or action body lowers to,
//! with its read paths, totality report and read footprint.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::idx::{IdxVec, ParamId, TableId, ValueId};
use super::matching::MatchTable;
use super::ty::CoreType;
use crate::Rounding;
use crate::entity_v2::link::LinkId;
use crate::entity_v2::object::PropertyId;
use crate::entity_v2::property::DecimalLiteral;
use crate::rule::SliceDeclaration;

/// `ruleVersion` of a v2 core-program rule (RuleIR v3).
pub const RULE_IR_V3_VERSION: &str = "3";

/// The only `ruleVersion` literal of a [`RulePayloadV3`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub enum RuleVersionV3 {
    #[default]
    #[serde(rename = "3")]
    V3,
}

/// A RuleIR v3 payload: named, canonical source of one core program.
///
/// Dense ids never appear here; the checker lowers `body` into a
/// [`CoreProgram`] in memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RulePayloadV3 {
    pub rule_id: String,
    pub rule_version: RuleVersionV3,
    /// Named, typed inputs in canonical key order.
    pub params: BTreeMap<String, CoreType>,
    pub output: CoreType,
    /// Bounded object reads the body may name through [`ReadPath::alias`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slice: Vec<SliceDeclaration>,
    pub body: crate::ZenExpression,
}

/// A typed core program: parameters, match tables and one body block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoreProgram {
    pub params: IdxVec<ParamId, Param>,
    #[serde(default, skip_serializing_if = "IdxVec::is_empty")]
    pub tables: IdxVec<TableId, MatchTable>,
    pub body: Block,
}

/// A named, typed program input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Param {
    pub name: String,
    pub ty: CoreType,
}

/// A sequence of bindings and the value it yields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Block {
    pub lets: Vec<Let>,
    pub result: ValueId,
}

/// One binding: `id: ty = op`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Let {
    pub id: ValueId,
    pub ty: CoreType,
    pub op: Op,
}

/// An exact constant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
pub enum Literal {
    Bool(bool),
    Int(i64),
    Decimal(DecimalLiteral),
    Text(String),
    Enum(String),
    /// An ISO 8601 calendar date (`YYYY-MM-DD`).
    Date(String),
    None,
}

/// A unary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum UnOp {
    Not,
    Neg,
    Abs,
    IsSome,
    Len,
}

/// A binary operator; arithmetic is checked and traps instead of wrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Min,
    Max,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// What [`Op::DateAddMonths`] does when the day does not exist in the target month.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DateOverflowMode {
    /// Clamp to the month's last day.
    Clamp,
    /// Trap with [`TrapKind::DateOverflow`].
    Reject,
}

/// One operation over earlier values, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Op {
    Const {
        value: Literal,
    },
    Param {
        param: ParamId,
    },
    Read {
        path: ReadPath,
    },
    Exists {
        path: ReadPath,
    },
    Un {
        fun: UnOp,
        arg: ValueId,
    },
    Bin {
        fun: BinOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    /// Exact division quantized to `scale` digits by `rounding`.
    Div {
        num: ValueId,
        den: ValueId,
        rounding: Rounding,
        scale: u8,
    },
    DateAddMonths {
        date: ValueId,
        months: ValueId,
        mode: DateOverflowMode,
    },
    If {
        cond: ValueId,
        then: Block,
        otherwise: Block,
    },
    /// The first (or every, per the table's hit policy) arm of `table` whose
    /// patterns match `scrutinees`.
    Match {
        table: TableId,
        scrutinees: Vec<ValueId>,
    },
    /// A left fold over a bounded list; `acc` and `elem` are bound in `step`.
    Fold {
        list: ValueId,
        init: ValueId,
        acc: ValueId,
        elem: ValueId,
        step: Block,
    },
    Unwrap {
        value: ValueId,
    },
    Field {
        record: ValueId,
        field: String,
    },
    /// Lower `value`'s label under the named declassification rule.
    Declassify {
        value: ValueId,
        rule: String,
    },
}

/// A stored property reached from a slice alias through zero or more link hops.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadPath {
    pub alias: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<LinkId>,
    pub property: PropertyId,
}

/// Why an operation can fail at run time.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum TrapKind {
    Overflow,
    DivByZero,
    UnwrapNone,
    OutOfRange,
    RoundingRequired,
    DateOverflow,
    ListTooLong,
    TextTooLong,
}

/// One operation that can trap, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrapSite {
    pub at: ValueId,
    pub kind: TrapKind,
}

/// Every reachable trap of a program and a bound on its evaluation steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TotalityReport {
    pub traps: Vec<TrapSite>,
    pub cost_bound: u64,
}

/// Where a read value comes from.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum ReadSource {
    /// The call's own input.
    Input,
    /// Committed state at the snapshot the commit reads.
    Snapshot,
    /// A write of the same commit, read back before it lands.
    Pending,
}

/// The paths one source contributes: values read and presence checks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Footprint {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub reads: BTreeSet<ReadPath>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub exists: BTreeSet<ReadPath>,
}

/// A program's read footprint, per source.
pub type FootprintMap = BTreeMap<ReadSource, Footprint>;
