use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::RelationKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ColumnType {
    Text,
    Bool,
    Int,
    Decimal { scale: u8 },
    TimestampMs,
    Scope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum TypedValue {
    Text(String),
    Bool(bool),
    Int(i64),
    Decimal { unscaled: i128, scale: u8 },
    TimestampMs(i64),
    Scope(norn_ir::ScopeRef),
}

impl TypedValue {
    #[must_use]
    pub const fn column_type(&self) -> ColumnType {
        match self {
            Self::Text(_) => ColumnType::Text,
            Self::Bool(_) => ColumnType::Bool,
            Self::Int(_) => ColumnType::Int,
            Self::Decimal { scale, .. } => ColumnType::Decimal { scale: *scale },
            Self::TimestampMs(_) => ColumnType::TimestampMs,
            Self::Scope(_) => ColumnType::Scope,
        }
    }

    const fn rank(&self) -> u8 {
        match self {
            Self::Bool(_) => 0,
            Self::Int(_) => 1,
            Self::Decimal { .. } => 2,
            Self::TimestampMs(_) => 3,
            Self::Scope(_) => 4,
            Self::Text(_) => 5,
        }
    }
}

impl PartialOrd for TypedValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TypedValue {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::Int(a), Self::Int(b)) | (Self::TimestampMs(a), Self::TimestampMs(b)) => a.cmp(b),
            (
                Self::Decimal {
                    unscaled: a,
                    scale: sa,
                },
                Self::Decimal {
                    unscaled: b,
                    scale: sb,
                },
            ) => sa.cmp(sb).then_with(|| a.cmp(b)),
            (Self::Scope(a), Self::Scope(b)) => [
                &a.org_id,
                &a.tenant_id,
                &a.workspace_id,
                &a.environment_id,
                &a.business_unit_id,
            ]
            .cmp(&[
                &b.org_id,
                &b.tenant_id,
                &b.workspace_id,
                &b.environment_id,
                &b.business_unit_id,
            ]),
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (lhs, rhs) => lhs.rank().cmp(&rhs.rank()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatticeOp {
    Min,
    Max,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggOp {
    Count,
    Sum,
    Min,
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Expr {
    Var { name: String },
    Lit { value: TypedValue },
    Add { lhs: Box<Self>, rhs: Box<Self> },
    Sub { lhs: Box<Self>, rhs: Box<Self> },
    Mul { lhs: Box<Self>, rhs: Box<Self> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Guard {
    Compare { lhs: Expr, op: CmpOp, rhs: Expr },
    Bind { var: String, expr: Expr },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AggregateSpec {
    pub op: AggOp,
    pub group_by: Vec<String>,
    pub target: Option<String>,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct V2Predicate {
    pub name: String,
    pub columns: Vec<ColumnType>,
    pub kind: RelationKind,
    #[serde(default)]
    pub lattice: Option<LatticeOp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum V2Term {
    Var(String),
    Const(TypedValue),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct V2Atom {
    pub predicate: String,
    pub terms: Vec<V2Term>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "atom",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum V2Literal {
    Positive(V2Atom),
    Negative(V2Atom),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct V2Rule {
    pub id: String,
    pub head: V2Atom,
    pub body: Vec<V2Literal>,
    #[serde(default)]
    pub guards: Vec<Guard>,
    #[serde(default)]
    pub aggregate: Option<AggregateSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct V2Program {
    pub predicates: Vec<V2Predicate>,
    pub rules: Vec<V2Rule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V2Budget {
    pub max_derived_facts: usize,
    pub max_work: usize,
    pub max_rounds: usize,
}

impl Default for V2Budget {
    fn default() -> Self {
        Self {
            max_derived_facts: 1_048_576,
            max_work: 16_000_000,
            max_rounds: 4_096,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivationWitness {
    pub rule_id: String,
    pub premises: Vec<(String, Vec<TypedValue>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V2Error {
    DuplicatePredicate(String),
    UnknownPredicate(String),
    ArityMismatch { predicate: String },
    TypeMismatch { detail: String },
    UnboundVariable { rule: String, var: String },
    UnstratifiedNegation { predicate: String },
    UnstratifiedAggregate { predicate: String },
    InvalidLattice { predicate: String },
    NegativeCycle { predicate: String },
    ArithmeticOverflow { rule: String },
    BudgetExceeded,
}

impl fmt::Display for V2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "datalog v2 error: {self:?}")
    }
}

impl std::error::Error for V2Error {}
