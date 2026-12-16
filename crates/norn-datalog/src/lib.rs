#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types, clippy::float_arithmetic)]

pub mod dataflow;
mod eval_join;
pub mod eval_program;
mod exec;
pub mod graph;
pub mod overlap;
pub mod parser;
mod plan_program;
pub mod program;
pub mod storage;
pub mod surface;
mod table;
mod validate;

pub use exec::{Evaluation, ExecBudget, Facts, Relation, Tuple, Usage, evaluate};
use serde::{Deserialize, Serialize};
pub use validate::{Budget, Code, Diagnostic, Group, Plan, validate};

#[doc = " Finite constants shared with the Datalog AST. No executable expressions."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Value {
    #[doc = " Verbatim declared identifier or metadata text."]
    Text(String),
    #[doc = " A declared Boolean flag."]
    Bool(bool),
    #[doc = " Exact envelope scope; absent dimensions remain absent, never wildcards."]
    Scope(norn_ir::ScopeRef),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Version {
    #[serde(rename = "norn.datalog.v1")]
    V1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Validation,
    Entailment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    Input,
    Derived,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Predicate {
    pub name: String,
    pub arity: usize,
    pub kind: RelationKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Term {
    Variable(String),
    Constant(Value),
    Aggregate(Aggregate),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aggregate {
    Min,
    Max,
    Sum,
    Count,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Atom {
    pub predicate: String,
    pub terms: Vec<Term>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "atom",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Literal {
    Positive(Atom),
    Negative(Atom),
}

impl Literal {
    #[must_use]
    pub const fn atom(&self) -> &Atom {
        match self {
            Self::Positive(atom) | Self::Negative(atom) => atom,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub mode: Mode,
    pub head: Atom,
    pub body: Vec<Literal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Program {
    pub version: Version,
    pub predicates: Vec<Predicate>,
    pub rules: Vec<Rule>,
}

impl Program {
    pub fn canonical_json(&self) -> Result<Vec<u8>, norn_canonical::CanonicalJsonError> {
        norn_canonical::canonical_json_of(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provenance {
    pub rule_id: Option<String>,
    pub minimal_derivation_height: u64,
    pub class: String,
    pub frontier: String,
}
