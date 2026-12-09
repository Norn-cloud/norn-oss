//! Deterministic, typed SMT-LIB2 encoding of a core-program law query.
//!
//! [`encode_violation_query`] asks for inputs on which a boolean law program
//! evaluates, without trapping, to `false`: `sat` is a claimed counterexample,
//! `unsat` a claimed proof. The encoding follows `norn_core::eval`:
//!
//! - `Int` and exact `Decimal`/`Quantity` values are SMT `Int` mantissas at
//!   their declared scale (never `Real`), with their declared range asserted
//!   on parameters and, as a trap, on every binding;
//! - `Enum` values are `Int` indices into their sorted value set; `Option`
//!   values are the `Opt` datatype, and `Unwrap` of `none` is a trap;
//! - every `Let` is one `define-fun` in binding order; `If` and `Match`
//!   branches carry their path condition, so a trap counts only where its
//!   binding is evaluated, and a `Match` no arm takes is a trap;
//! - an operation whose exact result needs rounding, reads, folds and text
//!   are refused with [`EncodeError::Unsupported`], never approximated.
//!
//! Names are `p<param>` and `v<value>`, so one program always yields the same
//! script bytes.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

use norn_core::Dec;
use norn_ir::DecimalLiteral;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::{Idx, TableId, ValueId};
use norn_ir::v2::matching::{HitPolicyV3, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy};

const PRELUDE: &str = "(set-logic ALL)\n(set-option :produce-models true)\n\
(declare-datatypes ((Opt 1)) ((par (T) ((none) (some (val T))))))\n";

/// Why a program has no exact encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// The construct at `at` has no exact SMT-LIB2 encoding here.
    Unsupported {
        at: Option<ValueId>,
        what: &'static str,
    },
    /// Writing the script failed.
    Format,
}

impl From<fmt::Error> for EncodeError {
    fn from(_error: fmt::Error) -> Self {
        Self::Format
    }
}

const fn unsupported(at: Option<ValueId>, what: &'static str) -> EncodeError {
    EncodeError::Unsupported { at, what }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Sort {
    Bool,
    Num { scale: u8, lo: i128, hi: i128 },
    Enum(Vec<String>),
    Opt(Box<Sort>),
}

impl Sort {
    fn of(ty: &CoreType) -> Option<Self> {
        match ty {
            CoreType::Bool => Some(Self::Bool),
            CoreType::Int(range) => Some(Self::Num {
                scale: 0,
                lo: i128::from(range.lo),
                hi: i128::from(range.hi),
            }),
            CoreType::Decimal(decimal) => Self::decimal(decimal),
            CoreType::Quantity(quantity) => Self::decimal(&quantity.amount),
            CoreType::Enum { values } => Some(Self::Enum(values.iter().cloned().collect())),
            CoreType::Option { inner } => Self::of(inner).map(|inner| Self::Opt(Box::new(inner))),
            CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => None,
        }
    }

    fn decimal(decimal: &DecimalTy) -> Option<Self> {
        Some(Self::Num {
            scale: decimal.scale,
            lo: scaled(&decimal.lo, decimal.scale)?,
            hi: scaled(&decimal.hi, decimal.scale)?,
        })
    }

    fn smt(&self) -> String {
        match self {
            Self::Bool => "Bool".to_owned(),
            Self::Num { .. } | Self::Enum(_) => "Int".to_owned(),
            Self::Opt(inner) => format!("(Opt {})", inner.smt()),
        }
    }

    const fn scale(&self) -> Option<u8> {
        match self {
            Self::Num { scale, .. } => Some(*scale),
            Self::Bool | Self::Enum(_) | Self::Opt(_) => None,
        }
    }

    fn range(&self, term: &str) -> Option<String> {
        match self {
            Self::Bool => None,
            Self::Num { lo, hi, .. } => Some(format!(
                "(and (<= {} {term}) (<= {term} {}))",
                int(*lo),
                int(*hi)
            )),
            Self::Enum(values) => Some(format!("(and (<= 0 {term}) (< {term} {}))", values.len())),
            Self::Opt(inner) => inner
                .range(&format!("(val {term})"))
                .map(|range| format!("(=> ((_ is some) {term}) {range})")),
        }
    }
}

fn pow10(digits: u8) -> Option<i128> {
    10_i128.checked_pow(u32::from(digits))
}

fn rescale(mantissa: i128, from: u8, to: u8) -> Option<i128> {
    mantissa.checked_mul(pow10(to.checked_sub(from)?)?)
}

fn scaled(literal: &DecimalLiteral, scale: u8) -> Option<i128> {
    let decimal = Dec::parse(literal.as_str())?;
    rescale(decimal.mantissa(), decimal.scale(), scale)
}

fn int(value: i128) -> String {
    if value < 0 {
        format!("(- {})", value.unsigned_abs())
    } else {
        value.to_string()
    }
}

fn name(id: ValueId) -> String {
    format!("v{}", id.raw())
}

fn all(terms: &[String]) -> String {
    match terms {
        [] => "true".to_owned(),
        [only] => only.clone(),
        [_, _, ..] => format!("(and {})", terms.join(" ")),
    }
}

fn none_of(terms: &[String]) -> String {
    match terms {
        [] => "true".to_owned(),
        [only] => format!("(not {only})"),
        [_, _, ..] => format!("(not (or {}))", terms.join(" ")),
    }
}

/// Encode the query "some valid input makes boolean `program` evaluate,
/// without trapping, to `false`".
///
/// # Errors
///
/// [`EncodeError`] when the program has a construct with no exact encoding
/// or does not yield a boolean.
pub fn encode_violation_query(program: &CoreProgram) -> Result<String, EncodeError> {
    let mut out = String::from(PRELUDE);
    for (index, param) in program.params.iter().enumerate() {
        let sort = Sort::of(&param.ty).ok_or_else(|| unsupported(None, "parameter type"))?;
        writeln!(out, "(declare-const p{index} {})", sort.smt())?;
        if let Some(range) = sort.range(&format!("p{index}")) {
            writeln!(out, "(assert {range})")?;
        }
    }
    let mut encoder = Encoder {
        program,
        sorts: BTreeMap::new(),
        body: String::new(),
        traps: Vec::new(),
    };
    let result = encoder.block(&program.body, "true")?;
    if *encoder.sort_of(result)? != Sort::Bool {
        return Err(unsupported(Some(result), "non-boolean law"));
    }
    out.push_str(&encoder.body);
    for trap in &encoder.traps {
        writeln!(out, "(assert (not {trap}))")?;
    }
    writeln!(out, "(assert (not {}))", name(result))?;
    out.push_str("(check-sat)\n(get-model)\n");
    Ok(out)
}

struct Encoder<'p> {
    program: &'p CoreProgram,
    sorts: BTreeMap<ValueId, Sort>,
    body: String,
    traps: Vec<String>,
}

impl Encoder<'_> {
    fn block(&mut self, block: &Block, path: &str) -> Result<ValueId, EncodeError> {
        for binding in &block.lets {
            self.binding(binding, path)?;
        }
        Ok(block.result)
    }

    fn binding(&mut self, binding: &Let, path: &str) -> Result<(), EncodeError> {
        let sort = Sort::of(&binding.ty).ok_or_else(|| unsupported(Some(binding.id), "type"))?;
        let term = self.term(binding, &sort, path)?;
        let name = name(binding.id);
        writeln!(self.body, "(define-fun {name} () {} {term})", sort.smt())?;
        if let Some(range) = sort.range(&name) {
            self.traps.push(format!("(and {path} (not {range}))"));
        }
        self.sorts.insert(binding.id, sort);
        Ok(())
    }

    fn sort_of(&self, id: ValueId) -> Result<&Sort, EncodeError> {
        self.sorts
            .get(&id)
            .ok_or_else(|| unsupported(Some(id), "unbound value"))
    }

    /// `id` as a term of `target`'s scale; a narrower target needs rounding.
    fn operand(&self, id: ValueId, target: &Sort) -> Result<String, EncodeError> {
        let source = self.sort_of(id)?;
        let (Some(from), Some(to)) = (source.scale(), target.scale()) else {
            return Ok(name(id));
        };
        match rescale(1, from, to) {
            Some(1) => Ok(name(id)),
            Some(factor) => Ok(format!("(* {} {factor})", name(id))),
            None => Err(unsupported(Some(id), "rounding rescale")),
        }
    }

    fn term(&mut self, binding: &Let, sort: &Sort, path: &str) -> Result<String, EncodeError> {
        let at = Some(binding.id);
        match &binding.op {
            Op::Const { value } => constant(value, sort).ok_or_else(|| unsupported(at, "constant")),
            Op::Param { param } => {
                let declared = self
                    .program
                    .params
                    .get(*param)
                    .and_then(|param| Sort::of(&param.ty))
                    .ok_or_else(|| unsupported(at, "parameter"))?;
                if declared.scale() != sort.scale() {
                    return Err(unsupported(at, "parameter rescale"));
                }
                Ok(format!("p{}", param.raw()))
            }
            Op::Un { fun, arg } => self.unary(*fun, *arg, sort, at),
            Op::Bin { fun, lhs, rhs } => self.binary(*fun, (*lhs, *rhs), sort, at),
            Op::If {
                cond,
                then,
                otherwise,
            } => {
                let cond = name(*cond);
                let then = self.block(then, &format!("(and {path} {cond})"))?;
                let otherwise = self.block(otherwise, &format!("(and {path} (not {cond}))"))?;
                let (then, otherwise) = (self.operand(then, sort)?, self.operand(otherwise, sort)?);
                Ok(format!("(ite {cond} {then} {otherwise})"))
            }
            Op::Match { table, scrutinees } => self.matching(*table, scrutinees, sort, path),
            Op::Unwrap { value } => {
                let inner = match self.sort_of(*value)? {
                    Sort::Opt(inner) => inner.scale(),
                    Sort::Bool | Sort::Num { .. } | Sort::Enum(_) => {
                        return Err(unsupported(at, "unwrap of a present value"));
                    }
                };
                if inner != sort.scale() {
                    return Err(unsupported(at, "unwrap rescale"));
                }
                let value = name(*value);
                self.traps
                    .push(format!("(and {path} (not ((_ is some) {value})))"));
                Ok(format!("(val {value})"))
            }
            Op::Declassify { value, .. } => self.operand(*value, sort),
            Op::Div { .. } => Err(unsupported(at, "rounded division")),
            Op::Read { .. } | Op::Exists { .. } => Err(unsupported(at, "snapshot read")),
            Op::DateAddMonths { .. } => Err(unsupported(at, "date arithmetic")),
            Op::Fold { .. } => Err(unsupported(at, "fold")),
            Op::Field { .. } => Err(unsupported(at, "record field")),
        }
    }

    fn unary(
        &self,
        fun: UnOp,
        arg: ValueId,
        sort: &Sort,
        at: Option<ValueId>,
    ) -> Result<String, EncodeError> {
        match fun {
            UnOp::Not => Ok(format!("(not {})", name(arg))),
            UnOp::Neg => Ok(format!("(- {})", self.operand(arg, sort)?)),
            UnOp::Abs => {
                let value = self.operand(arg, sort)?;
                Ok(format!("(ite (< {value} 0) (- {value}) {value})"))
            }
            UnOp::IsSome => Ok(format!("((_ is some) {})", name(arg))),
            UnOp::Len => Err(unsupported(at, "length")),
        }
    }

    fn binary(
        &self,
        fun: BinOp,
        (lhs, rhs): (ValueId, ValueId),
        sort: &Sort,
        at: Option<ValueId>,
    ) -> Result<String, EncodeError> {
        let pair = || -> Result<(String, String), EncodeError> {
            Ok((self.operand(lhs, sort)?, self.operand(rhs, sort)?))
        };
        let compare = |op: &str| -> Result<String, EncodeError> {
            let (left, right) = self.aligned(lhs, rhs)?;
            Ok(format!("({op} {left} {right})"))
        };
        match fun {
            BinOp::Add => pair().map(|(left, right)| format!("(+ {left} {right})")),
            BinOp::Sub => pair().map(|(left, right)| format!("(- {left} {right})")),
            BinOp::Min => pair().map(|(l, r)| format!("(ite (<= {l} {r}) {l} {r})")),
            BinOp::Max => pair().map(|(l, r)| format!("(ite (>= {l} {r}) {l} {r})")),
            BinOp::Mul => {
                let scales = (
                    self.sort_of(lhs)?.scale(),
                    self.sort_of(rhs)?.scale(),
                    sort.scale(),
                );
                let (Some(left), Some(right), Some(target)) = scales else {
                    return Err(unsupported(at, "product of non-numbers"));
                };
                let factor = left
                    .checked_add(right)
                    .and_then(|product| rescale(1, product, target))
                    .ok_or_else(|| unsupported(at, "rounded product"))?;
                Ok(format!("(* {} {} {factor})", name(lhs), name(rhs)))
            }
            BinOp::Eq => compare("="),
            BinOp::Ne => compare("distinct"),
            BinOp::Lt => compare("<"),
            BinOp::Le => compare("<="),
            BinOp::Gt => compare(">"),
            BinOp::Ge => compare(">="),
            BinOp::And => Ok(format!("(and {} {})", name(lhs), name(rhs))),
            BinOp::Or => Ok(format!("(or {} {})", name(lhs), name(rhs))),
        }
    }

    fn aligned(&self, lhs: ValueId, rhs: ValueId) -> Result<(String, String), EncodeError> {
        let common = match (self.sort_of(lhs)?.scale(), self.sort_of(rhs)?.scale()) {
            (Some(left), Some(right)) => Sort::Num {
                scale: left.max(right),
                lo: 0,
                hi: 0,
            },
            (None, _) | (_, None) => Sort::Bool,
        };
        Ok((self.operand(lhs, &common)?, self.operand(rhs, &common)?))
    }

    fn matching(
        &mut self,
        table: TableId,
        scrutinees: &[ValueId],
        sort: &Sort,
        path: &str,
    ) -> Result<String, EncodeError> {
        let program = self.program;
        let table = program
            .tables
            .get(table)
            .ok_or_else(|| unsupported(None, "match table"))?;
        if table.hit_policy == HitPolicyV3::Collect || table.columns.len() != scrutinees.len() {
            return Err(unsupported(None, "collect or ragged match"));
        }
        let mut columns = Vec::new();
        for (id, column) in scrutinees.iter().zip(&table.columns) {
            let column = Sort::of(column).ok_or_else(|| unsupported(Some(*id), "column type"))?;
            let term = self.operand(*id, &column)?;
            if let Some(range) = column.range(&term) {
                self.traps.push(format!("(and {path} (not {range}))"));
            }
            columns.push((term, column));
        }
        let mut taken: Vec<String> = Vec::new();
        let mut arms = Vec::new();
        for arm in table.arms.iter() {
            let matched = arm
                .pats
                .iter()
                .zip(&columns)
                .map(|(pat, (term, column))| pattern(term, column, pat))
                .collect::<Result<Vec<_>, _>>()?;
            let mut cond = all(&matched);
            if let Some(guard) = &arm.guard {
                let reach = format!("(and {path} {} {cond})", none_of(&taken));
                let guard = self.block(guard, &reach)?;
                cond = format!("(and {cond} {})", name(guard));
            }
            let reach = format!("(and {path} {} {cond})", none_of(&taken));
            let body = self.block(&arm.body, &reach)?;
            arms.push((cond.clone(), self.operand(body, sort)?));
            taken.push(cond);
        }
        self.traps.push(format!("(and {path} {})", none_of(&taken)));
        let Some(((_, last), rest)) = arms.split_last() else {
            return Err(unsupported(None, "empty match table"));
        };
        Ok(rest.iter().rev().fold(last.clone(), |acc, (cond, value)| {
            format!("(ite {cond} {value} {acc})")
        }))
    }
}

fn constant(value: &Literal, sort: &Sort) -> Option<String> {
    match (value, sort) {
        (Literal::Bool(flag), Sort::Bool) => Some(flag.to_string()),
        (Literal::Int(number), Sort::Num { scale, .. }) => {
            Some(int(rescale(i128::from(*number), 0, *scale)?))
        }
        (Literal::Decimal(decimal), Sort::Num { scale, .. }) => Some(int(scaled(decimal, *scale)?)),
        (Literal::Enum(member), Sort::Enum(values)) => values
            .iter()
            .position(|value| value == member)
            .map(|index| index.to_string()),
        (Literal::None, Sort::Opt(_)) => Some(format!("(as none {})", sort.smt())),
        _ => None,
    }
}

fn pattern(term: &str, sort: &Sort, pat: &Pat) -> Result<String, EncodeError> {
    let refused = || unsupported(None, "pattern");
    let interval = |lo: Option<i128>, hi: Option<i128>| -> Result<String, EncodeError> {
        let (lo, hi) = lo.zip(hi).ok_or_else(refused)?;
        Ok(format!(
            "(and (<= {} {term}) (<= {term} {}))",
            int(lo),
            int(hi)
        ))
    };
    match (pat, sort) {
        (Pat::Wild, _) => Ok("true".to_owned()),
        (Pat::Bool { value }, Sort::Bool) => Ok(format!("(= {term} {value})")),
        (Pat::IntRange(range), Sort::Num { scale, .. }) => interval(
            rescale(i128::from(range.lo), 0, *scale),
            rescale(i128::from(range.hi), 0, *scale),
        ),
        (Pat::DecInterval { lo, hi, .. }, Sort::Num { scale, .. }) => {
            interval(scaled(lo, *scale), scaled(hi, *scale))
        }
        (Pat::EnumIn { values }, Sort::Enum(all_values)) => {
            let indices: BTreeMap<&str, usize> = all_values
                .iter()
                .enumerate()
                .map(|(index, known)| (known.as_str(), index))
                .collect();
            let members = values
                .iter()
                .map(|value| {
                    let index = indices.get(value.as_str());
                    index.map(|index| format!("(= {term} {index})"))
                })
                .collect::<Option<Vec<_>>>()
                .ok_or_else(refused)?;
            Ok(match members.as_slice() {
                [] => "false".to_owned(),
                [only] => only.clone(),
                [_, _, ..] => format!("(or {})", members.join(" ")),
            })
        }
        (Pat::None, Sort::Opt(_)) => Ok(format!("(not ((_ is some) {term}))")),
        (Pat::Some { inner }, Sort::Opt(inner_sort)) => Ok(format!(
            "(and ((_ is some) {term}) {})",
            pattern(&format!("(val {term})"), inner_sort, inner)?
        )),
        _ => Err(refused()),
    }
}
