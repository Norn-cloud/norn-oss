#![doc = "```
use norn_ir::v2::idx::{ArmId, Idx, IdxVec, ValueId};
use norn_ir::v2::core::Block;
use norn_ir::v2::matching::{Arm, Exhaustiveness, HitPolicyV3, MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_match::{Value, analyze_match, compile_match, eval_match};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let body = Block { lets: Vec::new(), result: ValueId::from_raw(0) };
let mut arms = IdxVec::new();
arms.push(Arm { pats: vec![Pat::IntRange(IntRange { lo: 0, hi: 9 })], guard: None, body: body.clone() })?;
arms.push(Arm { pats: vec![Pat::IntRange(IntRange { lo: 11, hi: 20 })], guard: None, body })?;
let table = MatchTable {
    hit_policy: HitPolicyV3::First,
    columns: vec![CoreType::Int(IntRange { lo: 0, hi: 20 })],
    arms,
};
let report = analyze_match(&table, norn_match::DEFAULT_BUDGET)?;
let missing = vec![vec![Pat::IntRange(IntRange { lo: 10, hi: 10 })]];
assert_eq!(report.exhaustiveness, Exhaustiveness::Missing { rows: missing });
let compiled = compile_match(&table, norn_match::DEFAULT_MAX_NODES)?;
assert_eq!(eval_match(&compiled, &[Value::Int(12)], |_| true)?, Some(ArmId::from_raw(1)));
# Ok(())
# }
```"]
#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types, clippy::float_arithmetic)]

mod analyze;
mod compile;
pub mod decimal;
mod domain;
pub mod lower_jdm;
pub mod soundness;

use std::fmt;

use norn_ir::entity_v2::property::DecimalLiteral;
use norn_ir::v2::idx::ArmId;

pub use analyze::{
    MAX_MISSING_ROWS, analyze_match, check_exhaustiveness, find_overlaps, find_unreachable,
};
pub use compile::{
    CompiledMatch, EvalStep, MatchColumn, MatchCursor, compile_match, eval_match, eval_match_all,
    step_match,
};

pub const DEFAULT_BUDGET: u64 = 1_000_000;

pub const DEFAULT_MAX_NODES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchScrutinee<'a> {
    Bool(bool),
    Int(i64),
    Dec(i128, u8),
    Enum(&'a str),
    Text(&'a str),
    Absent,
    Present(&'a MatchScrutinee<'a>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Decimal(DecimalLiteral),
    Enum(String),
    Text(String),
    Absent,
    Present(Box<Value>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchError {
    Arity {
        arm: ArmId,
    },
    PatternType {
        arm: ArmId,
        column: usize,
    },
    UnknownVariant {
        arm: ArmId,
        column: usize,
        variant: String,
    },
    UnsupportedColumn {
        column: usize,
    },
    BadDecimal {
        column: usize,
    },
    TextDomain {
        column: usize,
    },
    CollectPolicy,
    TooLarge {
        bound: u64,
    },
    ValueCount {
        expected: usize,
        found: usize,
    },
    BadValue {
        column: usize,
    },
    GuardProtocol,
}

impl fmt::Display for MatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arity { arm } => write!(formatter, "arm {arm:?} has the wrong pattern count"),
            Self::PatternType { arm, column } => {
                write!(
                    formatter,
                    "arm {arm:?}: column {column} does not admit the pattern"
                )
            }
            Self::UnknownVariant {
                arm,
                column,
                variant,
            } => write!(
                formatter,
                "arm {arm:?}: column {column} has no variant `{variant}`"
            ),
            Self::UnsupportedColumn { column } => {
                write!(formatter, "column {column} admits only `_` patterns")
            }
            Self::BadDecimal { column } => {
                write!(formatter, "column {column} has an unrepresentable decimal")
            }
            Self::TextDomain { column } => {
                write!(
                    formatter,
                    "column {column} text literals exhaust the search"
                )
            }
            Self::CollectPolicy => formatter.write_str("a collect table has no single-arm cursor"),
            Self::TooLarge { bound } => write!(formatter, "exceeds the budget of {bound}"),
            Self::ValueCount { expected, found } => {
                write!(formatter, "expected {expected} scrutinees, found {found}")
            }
            Self::BadValue { column } => write!(formatter, "column {column} rejects the value"),
            Self::GuardProtocol => formatter.write_str("guard answer out of turn"),
        }
    }
}

impl std::error::Error for MatchError {}
