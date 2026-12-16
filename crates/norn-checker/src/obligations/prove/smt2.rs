#![doc = " Deterministic, typed SMT-LIB2 encoding of a core-program law query."]
#![doc = ""]
#![doc = " [`encode_violation_query`] asks for inputs on which a boolean law program"]
#![doc = " evaluates, without trapping, to `false`: `sat` is a claimed counterexample,"]
#![doc = " `unsat` a claimed proof. The encoding follows `norn_core::eval`:"]
#![doc = ""]
#![doc = " - `Int` and exact `Decimal`/`Quantity` values are SMT `Int` mantissas at"]
#![doc = "   their declared scale (never `Real`), with their declared range asserted"]
#![doc = "   on parameters and, as a trap, on every binding;"]
#![doc = " - `Enum` values are `Int` indices into their sorted value set; `Option`"]
#![doc = "   values are the `Opt` datatype, and `Unwrap` of `none` is a trap;"]
#![doc = " - every `Let` is one `define-fun` in binding order; `If` and `Match`"]
#![doc = "   branches carry their path condition, so a trap counts only where its"]
#![doc = "   binding is evaluated, and a `Match` no arm takes is a trap;"]
#![doc = " - an operation whose exact result needs rounding, reads, folds and text"]
#![doc = "   are refused with [`EncodeError::Unsupported`], never approximated."]
#![doc = ""]
#![doc = " Names are `p<param>` and `v<value>`, so one program always yields the same"]
#![doc = " script bytes."]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use norn_core::Dec;
use norn_ir::DecimalLiteral;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::{Idx, TableId, ValueId};
use norn_ir::v2::matching::{HitPolicyV3, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy};

const PRELUDE: &str = "(set-logic ALL)\n(set-option :produce-models true)\n\
(declare-datatypes ((Opt 1)) ((par (T) ((none) (some (val T))))))\n";

#[doc = " Why a program has no exact encoding."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    #[doc = " The construct at `at` has no exact SMT-LIB2 encoding here."]
    Unsupported {
        at: Option<ValueId>,
        what: &'static str,
    },
    #[doc = " Writing the script failed."]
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
        if decimal.scale > 28 {
            return None;
        }
        let lo = scaled(&decimal.lo, decimal.scale)?;
        let hi = scaled(&decimal.hi, decimal.scale)?;
        if lo > hi {
            return None;
        }
        Some(Self::Num {
            scale: decimal.scale,
            lo,
            hi,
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

    fn same_exact_representation(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bool, Self::Bool) | (Self::Enum(_), Self::Enum(_)) => true,
            (Self::Num { scale: left, .. }, Self::Num { scale: right, .. }) => left == right,
            (Self::Opt(left), Self::Opt(right)) => left.same_exact_representation(right),
            (
                Self::Bool | Self::Num { .. } | Self::Enum(_) | Self::Opt(_),
                Self::Bool | Self::Num { .. } | Self::Enum(_) | Self::Opt(_),
            ) => false,
        }
    }

    fn range(&self, term: &str, enums: &BTreeMap<String, usize>) -> Option<String> {
        match self {
            Self::Bool => None,
            Self::Num { lo, hi, .. } => Some(format!(
                "(and (<= {} {term}) (<= {term} {}))",
                int(*lo),
                int(*hi)
            )),
            Self::Enum(values) => {
                let members: Vec<String> = values
                    .iter()
                    .filter_map(|value| enums.get(value).map(|idx| format!("(= {term} {idx})")))
                    .collect();
                Some(match members.as_slice() {
                    [] => "false".to_owned(),
                    [only] => only.clone(),
                    [_, _, ..] => format!("(or {})", members.join(" ")),
                })
            }
            Self::Opt(inner) => inner
                .range(&format!("(val {term})"), enums)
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

fn collect_type_enums(ty: &CoreType, out: &mut BTreeSet<String>) {
    match ty {
        CoreType::Enum { values } => {
            for value in values {
                out.insert(value.clone());
            }
        }
        CoreType::Option { inner } => collect_type_enums(inner, out),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => {}
    }
}

fn collect_block_enums(block: &Block, out: &mut BTreeSet<String>) {
    for binding in &block.lets {
        collect_type_enums(&binding.ty, out);
        match &binding.op {
            Op::Const {
                value: Literal::Enum(member),
            } => {
                out.insert(member.clone());
            }
            Op::If {
                then, otherwise, ..
            } => {
                collect_block_enums(then, out);
                collect_block_enums(otherwise, out);
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::Div { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::Tally { .. }
            | Op::Fold { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
}

fn enum_universe(program: &CoreProgram) -> BTreeMap<String, usize> {
    let mut symbols = BTreeSet::new();
    for param in program.params.iter() {
        collect_type_enums(&param.ty, &mut symbols);
    }
    collect_block_enums(&program.body, &mut symbols);
    for table in program.tables.iter() {
        for column in &table.columns {
            collect_type_enums(column, &mut symbols);
        }
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                collect_block_enums(guard, &mut symbols);
            }
            collect_block_enums(&arm.body, &mut symbols);
        }
    }
    symbols
        .into_iter()
        .enumerate()
        .map(|(index, symbol)| (symbol, index))
        .collect()
}

#[doc = " Encode the query \"some valid input makes boolean `program` trap or evaluate"]
#[doc = " to `false`\"."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`EncodeError`] when the program has a construct with no exact encoding"]
#[doc = " or does not yield a boolean."]
pub fn encode_violation_query(program: &CoreProgram) -> Result<String, EncodeError> {
    let enums = enum_universe(program);
    let mut out = String::from(PRELUDE);
    for (index, param) in program.params.iter().enumerate() {
        let sort = Sort::of(&param.ty).ok_or_else(|| unsupported(None, "parameter type"))?;
        writeln!(out, "(declare-const p{index} {})", sort.smt())?;
        if let Some(range) = sort.range(&format!("p{index}"), &enums) {
            writeln!(out, "(assert {range})")?;
        }
    }
    let mut encoder = Encoder {
        program,
        enums: &enums,
        sorts: BTreeMap::new(),
        body: String::new(),
        traps: Vec::new(),
        paths: 0,
    };
    let result = encoder.block(&program.body, "true")?;
    if *encoder.sort_of(result)? != Sort::Bool {
        return Err(unsupported(Some(result), "non-boolean law"));
    }
    out.push_str(&encoder.body);
    if encoder.traps.is_empty() {
        writeln!(out, "(assert (not {}))", name(result))?;
    } else {
        writeln!(
            out,
            "(assert (or (not {}) {}))",
            name(result),
            encoder.traps.join(" ")
        )?;
    }
    out.push_str("(check-sat)\n(get-model)\n");
    Ok(out)
}

struct Encoder<'p> {
    program: &'p CoreProgram,
    enums: &'p BTreeMap<String, usize>,
    sorts: BTreeMap<ValueId, Sort>,
    body: String,
    traps: Vec<String>,
    paths: u32,
}

impl Encoder<'_> {
    fn define_path(&mut self, expr: &str) -> Result<String, EncodeError> {
        let id = self.paths;
        self.paths = self.paths.saturating_add(1);
        let sym = format!("path_{id}");
        writeln!(self.body, "(define-fun {sym} () Bool {expr})")?;
        Ok(sym)
    }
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
        if let Some(range) = sort.range(&name, self.enums) {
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

    #[doc = " `id` as a term of `target`'s scale; a narrower target needs rounding."]
    fn operand(&self, id: ValueId, target: &Sort) -> Result<String, EncodeError> {
        let source = self.sort_of(id)?;
        match (source, target) {
            (Sort::Num { scale: from, .. }, Sort::Num { scale: to, .. }) => {
                match rescale(1, *from, *to) {
                    Some(1) => Ok(name(id)),
                    Some(factor) => Ok(format!("(* {} {factor})", name(id))),
                    None => Err(unsupported(Some(id), "rounding rescale")),
                }
            }
            _ if source.same_exact_representation(target) => Ok(name(id)),
            _ => Err(unsupported(Some(id), "sort coercion")),
        }
    }

    fn term(&mut self, binding: &Let, sort: &Sort, path: &str) -> Result<String, EncodeError> {
        let at = Some(binding.id);
        match &binding.op {
            Op::Const { value } => {
                constant(value, sort, self.enums).ok_or_else(|| unsupported(at, "constant"))
            }
            Op::Param { param } => {
                let declared = self
                    .program
                    .params
                    .get(*param)
                    .and_then(|param| Sort::of(&param.ty))
                    .ok_or_else(|| unsupported(at, "parameter"))?;
                if !declared.same_exact_representation(sort) {
                    return Err(unsupported(at, "parameter coercion"));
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
                let then_path = self.define_path(&format!("(and {path} {cond})"))?;
                let then = self.block(then, &then_path)?;
                let else_path = self.define_path(&format!("(and {path} (not {cond}))"))?;
                let otherwise = self.block(otherwise, &else_path)?;
                let (then, otherwise) = (self.operand(then, sort)?, self.operand(otherwise, sort)?);
                Ok(format!("(ite {cond} {then} {otherwise})"))
            }
            Op::Match { table, scrutinees } => self.matching(*table, scrutinees, sort, path),
            Op::Unwrap { value } => {
                let inner = match self.sort_of(*value)? {
                    Sort::Opt(inner) => inner.as_ref(),
                    Sort::Bool | Sort::Num { .. } | Sort::Enum(_) => {
                        return Err(unsupported(at, "unwrap of a present value"));
                    }
                };
                if !inner.same_exact_representation(sort) {
                    return Err(unsupported(at, "unwrap coercion"));
                }
                let value = name(*value);
                self.traps
                    .push(format!("(and {path} (not ((_ is some) {value})))"));
                Ok(format!("(val {value})"))
            }
            Op::Declassify { value, .. } | Op::Endorse { value, .. } => self.operand(*value, sort),
            Op::Div { .. } => Err(unsupported(at, "rounded division")),
            Op::ScaledBinary { .. } => Err(unsupported(at, "scaled arithmetic")),
            Op::Read { .. } | Op::Exists { .. } => Err(unsupported(at, "snapshot read")),
            Op::DateAddMonths { .. } | Op::DaysBetween { .. } | Op::AddDays { .. } => {
                Err(unsupported(at, "date arithmetic"))
            }
            Op::AddSeconds { .. } | Op::SecondsBetween { .. } => {
                Err(unsupported(at, "timestamp arithmetic"))
            }
            Op::IntervalsOverlap { .. } => Err(unsupported(at, "interval overlap")),
            Op::ResolveLocalTimestamp { .. } => Err(unsupported(at, "local timestamp resolution")),
            Op::StartsWith { .. } => Err(unsupported(at, "text prefix check")),
            Op::Take { .. } => Err(unsupported(at, "text prefix slice")),
            Op::Tokens { .. } => Err(unsupported(at, "text tokenization")),
            Op::ListConcat { .. } => Err(unsupported(at, "list concatenation")),
            Op::Tally { .. } => Err(unsupported(at, "list tally")),
            Op::Fold { .. } => Err(unsupported(at, "fold")),
            Op::Record { .. } | Op::List { .. } => Err(unsupported(at, "collection construction")),
            Op::Field { .. } => Err(unsupported(at, "record field")),
            Op::ReadSetting { .. } => Err(unsupported(at, "setting read")),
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
            UnOp::Trim => Err(unsupported(at, "text trim")),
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
            BinOp::TryMul | BinOp::NearestQuotients => {
                Err(unsupported(at, "checked decimal operation"))
            }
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
        let left_sort = self.sort_of(lhs)?;
        let right_sort = self.sort_of(rhs)?;
        match (left_sort, right_sort) {
            (Sort::Num { scale: left, .. }, Sort::Num { scale: right, .. }) => {
                let common = Sort::Num {
                    scale: (*left).max(*right),
                    lo: 0,
                    hi: 0,
                };
                Ok((self.operand(lhs, &common)?, self.operand(rhs, &common)?))
            }
            _ if left_sort.same_exact_representation(right_sort) => Ok((name(lhs), name(rhs))),
            _ => Err(unsupported(None, "incomparable sorts")),
        }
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
            if let Some(range) = column.range(&term, self.enums) {
                self.traps.push(format!("(and {path} (not {range}))"));
            }
            columns.push((term, column));
        }
        let mut rem_path = path.to_owned();
        let mut arms = Vec::with_capacity(table.arms.len());
        for arm in table.arms.iter() {
            if arm.pats.len() != columns.len() {
                return Err(unsupported(None, "ragged match arm"));
            }
            let matched = arm
                .pats
                .iter()
                .zip(&columns)
                .map(|(pat, (term, column))| pattern(term, column, pat, self.enums))
                .collect::<Result<Vec<_>, _>>()?;
            let pat_expr = all(&matched);
            let mut cond_sym = self.define_path(&pat_expr)?;
            if let Some(guard) = &arm.guard {
                let guard_reach = self.define_path(&format!("(and {rem_path} {cond_sym})"))?;
                let guard = self.block(guard, &guard_reach)?;
                cond_sym = self.define_path(&format!("(and {cond_sym} {})", name(guard)))?;
            }
            let body_reach = self.define_path(&format!("(and {rem_path} {cond_sym})"))?;
            let body = self.block(&arm.body, &body_reach)?;
            arms.push((cond_sym.clone(), self.operand(body, sort)?));
            rem_path = self.define_path(&format!("(and {rem_path} (not {cond_sym}))"))?;
        }
        self.traps.push(rem_path);
        let Some(((_, last), rest)) = arms.split_last() else {
            return Err(unsupported(None, "empty match table"));
        };
        Ok(rest.iter().rev().fold(last.clone(), |acc, (cond, value)| {
            format!("(ite {cond} {value} {acc})")
        }))
    }
}

fn constant(value: &Literal, sort: &Sort, enums: &BTreeMap<String, usize>) -> Option<String> {
    match (value, sort) {
        (Literal::Bool(flag), Sort::Bool) => Some(flag.to_string()),
        (Literal::Int(number), Sort::Num { scale, .. }) => {
            Some(int(rescale(i128::from(*number), 0, *scale)?))
        }
        (Literal::Decimal(decimal), Sort::Num { scale, .. }) => Some(int(scaled(decimal, *scale)?)),
        (Literal::Enum(member), Sort::Enum(values)) => {
            if values.iter().any(|value| value == member) {
                enums.get(member).map(usize::to_string)
            } else {
                None
            }
        }
        (Literal::None, Sort::Opt(_)) => Some(format!("(as none {})", sort.smt())),
        _ => None,
    }
}

fn pattern(
    term: &str,
    sort: &Sort,
    pat: &Pat,
    enums: &BTreeMap<String, usize>,
) -> Result<String, EncodeError> {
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
            let declared: BTreeMap<&str, usize> = all_values
                .iter()
                .filter_map(|known| enums.get(known).map(|index| (known.as_str(), *index)))
                .collect();
            let members = values
                .iter()
                .map(|value| {
                    declared
                        .get(value.as_str())
                        .map(|index| format!("(= {term} {index})"))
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
            pattern(&format!("(val {term})"), inner_sort, inner, enums)?
        )),
        _ => Err(refused()),
    }
}
