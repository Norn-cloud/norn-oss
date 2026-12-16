#![doc = " `norn-match`: coverage analysis and decision-DAG compilation for v2 match"]
#![doc = " tables ([`norn_ir::v2::matching::MatchTable`])."]
#![doc = ""]
#![doc = " Ring 0 — pure, deterministic and `wasm32-unknown-unknown` clean. Every"]
#![doc = " column splits into atoms: disjoint value classes each pattern covers whole"]
#![doc = " or misses whole (elementary intervals at the column's own scale for"]
#![doc = " `int`, `decimal` and `quantity`, declared variants for `enum`, literals"]
#![doc = " plus one class of every other string for `text`, absence plus the inner"]
#![doc = " atoms for `option`). The analyses are exact over atoms:"]
#![doc = ""]
#![doc = " - [`check_exhaustiveness`]: Maranget usefulness of the unguarded arms; a"]
#![doc = "   guarded arm covers nothing. Missing rows are concrete and replayable."]
#![doc = " - [`find_unreachable`]: arms the earlier unguarded arms cover."]
#![doc = " - [`find_overlaps`]: pairs of arms that match at least one common value."]
#![doc = " - [`analyze_match`]: all three under one step budget, as a"]
#![doc = "   [`norn_ir::v2::matching::MatchReport`]."]
#![doc = ""]
#![doc = " [`compile_match`] builds a hash-consed decision DAG under a node budget for"]
#![doc = " every hit policy; [`MatchCursor`] and [`step_match`] walk a `first` or"]
#![doc = " `unique` DAG, returning [`EvalStep::Guard`] so the caller evaluates guards"]
#![doc = " without this crate depending on an evaluator, and [`eval_match_all`]"]
#![doc = " returns every arm a `collect` DAG selects. This crate is the single match"]
#![doc = " authority: `norn-core` admission delegates typing, exhaustiveness and"]
#![doc = " `unique` disjointness here. [`CompiledMatch::inspected_columns`] gives the"]
#![doc = " columns a source-order evaluation depends on, for information-flow checks."]
#![doc = ""]
#![doc = " ```"]
#![doc = " use norn_ir::v2::idx::{ArmId, Idx, IdxVec, ValueId};"]
#![doc = " use norn_ir::v2::core::Block;"]
#![doc = " use norn_ir::v2::matching::{Arm, Exhaustiveness, HitPolicyV3, MatchTable, Pat};"]
#![doc = " use norn_ir::v2::ty::{CoreType, IntRange};"]
#![doc = " use norn_match::{Value, analyze_match, compile_match, eval_match};"]
#![doc = ""]
#![doc = " # fn main() -> Result<(), Box<dyn std::error::Error>> {"]
#![doc = " let body = Block { lets: Vec::new(), result: ValueId::from_raw(0) };"]
#![doc = " let mut arms = IdxVec::new();"]
#![doc = " arms.push(Arm { pats: vec![Pat::IntRange(IntRange { lo: 0, hi: 9 })], guard: None, body: body.clone() })?;"]
#![doc = " arms.push(Arm { pats: vec![Pat::IntRange(IntRange { lo: 11, hi: 20 })], guard: None, body })?;"]
#![doc = " let table = MatchTable {"]
#![doc = "     hit_policy: HitPolicyV3::First,"]
#![doc = "     columns: vec![CoreType::Int(IntRange { lo: 0, hi: 20 })],"]
#![doc = "     arms,"]
#![doc = " };"]
#![doc = " let report = analyze_match(&table, norn_match::DEFAULT_BUDGET)?;"]
#![doc = " let missing = vec![vec![Pat::IntRange(IntRange { lo: 10, hi: 10 })]];"]
#![doc = " assert_eq!(report.exhaustiveness, Exhaustiveness::Missing { rows: missing });"]
#![doc = " let compiled = compile_match(&table, norn_match::DEFAULT_MAX_NODES)?;"]
#![doc = " assert_eq!(eval_match(&compiled, &[Value::Int(12)], |_| true)?, Some(ArmId::from_raw(1)));"]
#![doc = " # Ok(())"]
#![doc = " # }"]
#![doc = " ```"]
#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types, clippy::float_arithmetic)]

mod analyze;
mod compile;
pub mod decimal;
mod domain;
pub mod lower_jdm;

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

#[doc = " The default analysis step budget; one step is one row visit or one atom"]
#[doc = " membership test."]
pub const DEFAULT_BUDGET: u64 = 1_000_000;

#[doc = " The default compile-time node budget."]
pub const DEFAULT_MAX_NODES: usize = 4096;

#[doc = " Borrowed zero-allocation scrutinee value for hot-path matching."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchScrutinee<'a> {
    Bool(bool),
    Int(i64),
    #[doc = " Exact decimal `(mantissa, scale)` representing `mantissa * 10^-scale`."]
    Dec(i128, u8),
    Enum(&'a str),
    Text(&'a str),
    #[doc = " An absent optional value."]
    Absent,
    #[doc = " A present optional value."]
    Present(&'a MatchScrutinee<'a>),
}

#[doc = " One scrutinee value."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    #[doc = " Exactly representable at the column's scale."]
    Decimal(DecimalLiteral),
    Enum(String),
    Text(String),
    #[doc = " An absent optional value."]
    Absent,
    #[doc = " A present optional value."]
    Present(Box<Value>),
}

#[doc = " Why a table cannot be analysed, compiled or evaluated."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchError {
    #[doc = " The arm has a pattern count other than the column count."]
    Arity { arm: ArmId },
    #[doc = " The column type does not admit the arm's pattern."]
    PatternType { arm: ArmId, column: usize },
    #[doc = " An `enum` pattern names a value the column does not declare."]
    UnknownVariant {
        arm: ArmId,
        column: usize,
        variant: String,
    },
    #[doc = " The column type has no match patterns (`currency`, `instant`, `date`,"]
    #[doc = " `duration`, `list`, `record` and `json-ext`)."]
    UnsupportedColumn { column: usize },
    #[doc = " A decimal bound is malformed or outside `i128` units at the column"]
    #[doc = " scale."]
    BadDecimal { column: usize },
    #[doc = " The text literals leave no other string to stand for the rest."]
    TextDomain { column: usize },
    #[doc = " A `collect` table selects many arms; it has no single-arm cursor"]
    #[doc = " (evaluate it with [`eval_match_all`])."]
    CollectPolicy,
    #[doc = " The work or node budget ran out."]
    TooLarge { bound: u64 },
    #[doc = " The scrutinee count differs from the column count."]
    ValueCount { expected: usize, found: usize },
    #[doc = " The value is of another type than the column or outside its domain."]
    BadValue { column: usize },
    #[doc = " A guard answer was given with no guard pending, or withheld from one."]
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
