//! Typed, bounded exact numeric/Boolean affine lowering for [`CoreProgram`].
//!
//! Emits the exact internal grammar consumed by `Number`, `Predicate`,
//! `agreement` and `values`, enforcing read scope, closed scalar types,
//! strict SSA, exactness/bounds, and expansion budgets including nested
//! field substitutions.

mod normalize;

use super::{demand, extract_scaled_range, narrow_program_reads, scaled};
use norn_core::{AdmittedCore, CoreEnv, admit_core};
use norn_ir::UnitRef;
use norn_ir::v2::core::{
    BinOp, CoreProgram, Let, Literal, Op, ReadPath, ReadSource, TrapKind, UnOp,
};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::{CoreType, DecimalTy};
use std::collections::{BTreeMap, BTreeSet};

const MAX_SCALE: u32 = 6;
const MAX_LETS: usize = 256;
const MAX_DEPTH: usize = 64;
const MAX_TOKENS: usize = 256;
const MAX_OUTPUT_BYTES: usize = 4096;
const MAX_CUMULATIVE_BYTES: usize = 16_384;
const MAX_CUMULATIVE_TOKENS: usize = 1024;
const MAX_LITERAL_BYTES: usize = 64;
const CORE_BUDGET: u64 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ValueType {
    Bool,
    Numeric { scale: u32, unit: Option<UnitRef> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// Identifier, unsigned integer, Boolean literal, or one balanced outer `(...)`.
    Atom,
    /// Unary negation or negative integer literal (starts with `-`).
    Neg,
    /// Additive sum or difference (`a + b`, `a - b`).
    Add,
    /// Comparison (`a == b`, `a <= b`, etc.).
    Compare,
    /// Logical negation (`not(...)`).
    Not,
    /// Conjunction (`a and b`).
    And,
    /// Disjunction (`a or b`).
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wrap {
    Plain,
    Parens,
}

impl Wrap {
    const fn when(parens: bool) -> Self {
        if parens { Self::Parens } else { Self::Plain }
    }

    const fn extra_tokens(self) -> usize {
        match self {
            Self::Plain => 0,
            Self::Parens => 2,
        }
    }

    const fn extra_depth(self) -> usize {
        match self {
            Self::Plain => 0,
            Self::Parens => 1,
        }
    }
}

#[derive(Debug, Clone)]
struct Lowered {
    text: String,
    ty: ValueType,
    form: Form,
    tokens: usize,
    depth: usize,
}

#[derive(Default)]
struct Budget {
    cumulative_bytes: usize,
    cumulative_tokens: usize,
}

impl Budget {
    fn check_node(&mut self, bytes: usize, tokens: usize, depth: usize) -> Result<(), String> {
        demand(
            bytes <= MAX_OUTPUT_BYTES,
            "expanded expression exceeds exact arithmetic budget",
        )?;
        demand(tokens <= MAX_TOKENS, "expression arithmetic budget")?;
        demand(depth <= MAX_DEPTH, "expression nesting budget")?;
        self.cumulative_bytes = self
            .cumulative_bytes
            .checked_add(bytes)
            .filter(|total| *total <= MAX_CUMULATIVE_BYTES)
            .ok_or("expanded expression exceeds exact arithmetic budget")?;
        self.cumulative_tokens = self
            .cumulative_tokens
            .checked_add(tokens)
            .filter(|total| *total <= MAX_CUMULATIVE_TOKENS)
            .ok_or("expression arithmetic budget")?;
        Ok(())
    }
}

struct LowerContext<'a> {
    fields: &'a BTreeMap<String, String>,
    trapped: BTreeSet<ValueId>,
    scale: u32,
    alias: &'a str,
}

#[derive(Debug, Clone, Copy)]
struct BinarySpec {
    operator: &'static str,
    left: Wrap,
    right: Wrap,
    form: Form,
}

pub(super) struct BoundedBounds<'a> {
    pub(super) fields: &'a BTreeMap<String, String>,
    pub(super) intervals: &'a BTreeMap<String, (i128, i128)>,
    pub(super) scale: u32,
    pub(super) unit: Option<&'a UnitRef>,
    pub(super) alias: &'a str,
}

pub(super) struct BoundedLowered {
    pub(super) text: String,
    pub(super) range: Option<(i128, i128)>,
}

fn resolve_source(alias: &str) -> Result<ReadSource, String> {
    match alias {
        "input" => Ok(ReadSource::Input),
        "self" => Ok(ReadSource::Snapshot),
        _ => Err("unsupported expression read scope".into()),
    }
}

fn admit_program(
    program: &CoreProgram,
    alias: &str,
    source: ReadSource,
) -> Result<AdmittedCore, String> {
    let env = CoreEnv {
        aliases: BTreeMap::from([(alias.to_owned(), source)]),
        budget: CORE_BUDGET,
    };
    let admitted = admit_core(program.clone(), &env)
        .map_err(|error| format!("invalid Core expression: {error}"))?;
    demand(
        admitted.report().cost_bound <= admitted.budget(),
        "expression exceeds Core budget",
    )?;
    demand(
        admitted.settings().is_empty(),
        "settings unsupported in exact affine lowering",
    )?;
    Ok(admitted)
}

fn reachable_and_read_deps(program: &CoreProgram) -> (BTreeSet<ValueId>, BTreeSet<ValueId>) {
    let mut read_dependent = BTreeSet::new();
    for binding in &program.body.lets {
        let depends = if matches!(&binding.op, Op::Read { .. }) {
            true
        } else if let Op::Un { arg, .. } = &binding.op {
            BTreeSet::contains(&read_dependent, arg)
        } else if let Op::Bin { lhs, rhs, .. } = &binding.op {
            BTreeSet::contains(&read_dependent, lhs) || BTreeSet::contains(&read_dependent, rhs)
        } else {
            false
        };
        if depends {
            read_dependent.insert(binding.id);
        }
    }
    let mut reachable = BTreeSet::from([program.body.result]);
    for binding in program.body.lets.iter().rev() {
        if !BTreeSet::contains(&reachable, &binding.id) {
            continue;
        }
        if let Op::Un { arg, .. } = &binding.op {
            reachable.insert(*arg);
        } else if let Op::Bin { lhs, rhs, .. } = &binding.op {
            reachable.insert(*lhs);
            reachable.insert(*rhs);
        }
    }
    (reachable, read_dependent)
}

fn lower_program_body(program: &CoreProgram, context: &LowerContext<'_>) -> Result<String, String> {
    let mut bindings = BTreeMap::new();
    let mut budget = Budget::default();
    for binding in &program.body.lets {
        demand(!bindings.contains_key(&binding.id), "duplicate SSA binding")?;
        let lowered = lower_binding(binding, &bindings, context, &mut budget)?;
        bindings.insert(binding.id, lowered);
    }
    let result = bindings
        .remove(&program.body.result)
        .ok_or("unbound Core result")?;
    demand(
        result.text.len() <= MAX_OUTPUT_BYTES,
        "expanded expression exceeds exact arithmetic budget",
    )?;
    Ok(result.text)
}

pub(super) fn expression(
    program: &CoreProgram,
    fields: &BTreeMap<String, String>,
    scale: u32,
    alias: &str,
) -> Result<String, String> {
    demand(scale <= MAX_SCALE, "decimal exceeds exact bounded profile")?;
    let source = resolve_source(alias)?;
    validate_shape(program, fields, alias)?;
    let admitted = admit_program(program, alias, source)?;
    let (reachable, read_dependent) = reachable_and_read_deps(program);
    for site in &admitted.report().traps {
        demand(
            site.kind == TrapKind::Overflow,
            "Core expression may trap outside exact arithmetic profile",
        )?;
        demand(
            BTreeSet::contains(&reachable, &site.at),
            "unused Core binding may overflow",
        )?;
        demand(
            BTreeSet::contains(&read_dependent, &site.at),
            "constant Core expression may overflow",
        )?;
    }
    let context = LowerContext {
        fields,
        trapped: admitted.report().traps.iter().map(|site| site.at).collect(),
        scale,
        alias,
    };
    lower_program_body(program, &context)
}

pub(super) fn expression_bounded(
    program: &CoreProgram,
    bounds: &BoundedBounds<'_>,
) -> Result<BoundedLowered, String> {
    demand(
        bounds.scale <= MAX_SCALE,
        "decimal exceeds exact bounded profile",
    )?;
    let source = resolve_source(bounds.alias)?;
    let admitted = admit_program(program, bounds.alias, source)?;
    demand(
        admitted
            .report()
            .traps
            .iter()
            .all(|site| site.kind == TrapKind::Overflow),
        "Core expression may trap outside exact arithmetic profile",
    )?;
    let reduced = normalize::reduce(program, bounds)?;
    let program = &reduced;
    validate_shape(program, bounds.fields, bounds.alias)?;
    let narrowed = narrow_program_reads(program, bounds.intervals, bounds.scale, bounds.unit)?;
    let bounded_admitted = admit_program(&narrowed, bounds.alias, source)?;
    demand(
        bounded_admitted.report().traps.is_empty(),
        "Core expression may overflow or trap within finite bounds",
    )?;
    let context = LowerContext {
        fields: bounds.fields,
        trapped: BTreeSet::new(),
        scale: bounds.scale,
        alias: bounds.alias,
    };
    let text = lower_program_body(program, &context)?;
    let range = extract_scaled_range(bounded_admitted.range(), bounds.scale, bounds.unit)?;
    Ok(BoundedLowered { text, range })
}

fn validate_shape(
    program: &CoreProgram,
    fields: &BTreeMap<String, String>,
    alias: &str,
) -> Result<(), String> {
    demand(
        program.params.is_empty(),
        "parameterized Core program unsupported",
    )?;
    demand(
        program.tables.is_empty(),
        "match tables unsupported in exact affine lowering",
    )?;
    demand(
        !program.body.lets.is_empty() && program.body.lets.len() <= MAX_LETS,
        "expression exceeds lowering budget",
    )?;
    let mut defined = BTreeSet::new();
    for binding in &program.body.lets {
        demand(defined.insert(binding.id), "duplicate SSA binding")?;
        let _ty = closed_type(&binding.ty)?;
        validate_op(&binding.op, fields, alias)?;
    }
    demand(
        defined.contains(&program.body.result),
        "unbound Core result",
    )
}

fn validate_op(op: &Op, fields: &BTreeMap<String, String>, alias: &str) -> Result<(), String> {
    match op {
        Op::Const { value } => match value {
            Literal::Bool(_) | Literal::Int(_) => Ok(()),
            Literal::Decimal(literal) => demand(
                literal.as_str().len() <= MAX_LITERAL_BYTES,
                "decimal exceeds exact bounded profile",
            ),
            Literal::Text(_) | Literal::Enum(_) | Literal::Date(_) | Literal::None => {
                Err("unsupported constant in exact affine lowering".into())
            }
        },
        Op::Read { path } => {
            demand(
                path.alias == alias && path.hops.is_empty(),
                "unsupported expression read scope",
            )?;
            demand(
                fields.contains_key(path.property.as_str()),
                "unsupported field read",
            )
        }
        Op::Un { fun, .. } => match fun {
            UnOp::Not | UnOp::Neg => Ok(()),
            UnOp::Abs | UnOp::IsSome | UnOp::Len | UnOp::Trim => {
                Err("unsupported unary Core operation".into())
            }
        },
        Op::Bin { fun, .. } => match fun {
            BinOp::Add
            | BinOp::Sub
            | BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or => Ok(()),
            BinOp::Mul | BinOp::Min | BinOp::TryMul | BinOp::NearestQuotients | BinOp::Max => {
                Err("unsupported binary Core operation".into())
            }
        },
        Op::Param { .. }
        | Op::Exists { .. }
        | Op::Div { .. }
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
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => {
            Err("unsupported Core operation in exact affine lowering".into())
        }
    }
}

fn closed_decimal(decimal: &DecimalTy, unit: Option<UnitRef>) -> Result<ValueType, String> {
    demand(
        decimal.rounding.is_none(),
        "rounded decimal unsupported in exact profile",
    )?;
    demand(
        decimal.lo.as_str().len() <= MAX_LITERAL_BYTES
            && decimal.hi.as_str().len() <= MAX_LITERAL_BYTES,
        "decimal bounds exceed exact bounded profile",
    )?;
    let scale = u32::from(decimal.scale);
    demand(scale <= MAX_SCALE, "decimal exceeds exact bounded profile")?;
    Ok(ValueType::Numeric { scale, unit })
}

fn closed_type(ty: &CoreType) -> Result<ValueType, String> {
    match ty {
        CoreType::Bool => Ok(ValueType::Bool),
        CoreType::Int(range) => {
            demand(range.lo <= range.hi, "invalid integer bounds")?;
            Ok(ValueType::Numeric {
                scale: 0,
                unit: None,
            })
        }
        CoreType::Decimal(decimal) => closed_decimal(decimal, None),
        CoreType::Quantity(quantity) => {
            closed_decimal(&quantity.amount, Some(quantity.unit.clone()))
        }
        CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => Err("unsupported Core type in exact affine lowering".into()),
    }
}

fn lower_binding(
    binding: &Let,
    bindings: &BTreeMap<ValueId, Lowered>,
    context: &LowerContext<'_>,
    budget: &mut Budget,
) -> Result<Lowered, String> {
    let binding_ty = closed_type(&binding.ty)?;
    match &binding.op {
        Op::Const { value } => lower_const(
            value,
            &binding_ty,
            context.trapped.contains(&binding.id),
            context.scale,
            budget,
        ),
        Op::Read { path } => lower_read(path, &binding_ty, context, budget),
        Op::Un { fun, arg } => {
            let operand = bindings.get(arg).ok_or("unbound Core value")?;
            lower_unary(*fun, operand, &binding_ty, budget)
        }
        Op::Bin { fun, lhs, rhs } => {
            let left = bindings.get(lhs).ok_or("unbound Core value")?;
            let right = bindings.get(rhs).ok_or("unbound Core value")?;
            lower_binary(*fun, left, right, &binding_ty, budget)
        }
        Op::Param { .. }
        | Op::Exists { .. }
        | Op::Div { .. }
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
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => {
            Err("unsupported Core operation in exact affine lowering".into())
        }
    }
}

fn lower_const(
    literal: &Literal,
    binding_ty: &ValueType,
    has_trap: bool,
    scale: u32,
    budget: &mut Budget,
) -> Result<Lowered, String> {
    demand(
        !has_trap,
        "constant expression traps or exceeds declared bounds",
    )?;
    let (text, form, tokens, depth) = match (literal, binding_ty) {
        (Literal::Bool(flag), ValueType::Bool) => (
            if *flag { "true" } else { "false" }.to_owned(),
            Form::Atom,
            1,
            1,
        ),
        (Literal::Int(value), ValueType::Numeric { .. }) => {
            numeric_literal(scaled(&value.to_string(), scale)?)
        }
        (Literal::Decimal(value), ValueType::Numeric { .. }) => {
            numeric_literal(scaled(value.as_str(), scale)?)
        }
        (
            Literal::Bool(_)
            | Literal::Int(_)
            | Literal::Decimal(_)
            | Literal::Text(_)
            | Literal::Enum(_)
            | Literal::Date(_)
            | Literal::None,
            ValueType::Bool | ValueType::Numeric { .. },
        ) => return Err("unsupported constant in exact affine lowering".into()),
    };
    budget.check_node(text.len(), tokens, depth)?;
    Ok(Lowered {
        text,
        ty: binding_ty.clone(),
        form,
        tokens,
        depth,
    })
}

fn numeric_literal(value: i64) -> (String, Form, usize, usize) {
    if value < 0 {
        (value.to_string(), Form::Neg, 2, 2)
    } else {
        (value.to_string(), Form::Atom, 1, 1)
    }
}

fn lower_read(
    path: &ReadPath,
    binding_ty: &ValueType,
    context: &LowerContext<'_>,
    budget: &mut Budget,
) -> Result<Lowered, String> {
    demand(
        path.alias == context.alias && path.hops.is_empty(),
        "unsupported expression read scope",
    )?;
    match binding_ty {
        ValueType::Numeric {
            scale: field_scale, ..
        } => {
            demand(*field_scale == context.scale, "read field scale mismatch")?;
        }
        ValueType::Bool => return Err("unsupported Boolean field read".into()),
    }
    let raw = context
        .fields
        .get(path.property.as_str())
        .ok_or("unsupported field read")?;
    let (text, form, tokens, depth) = measure_substitution(raw)?;
    budget.check_node(text.len(), tokens, depth)?;
    Ok(Lowered {
        text,
        ty: binding_ty.clone(),
        form,
        tokens,
        depth,
    })
}

fn charge_unary(
    operand: &Lowered,
    extra_bytes: usize,
    extra_tokens: usize,
    extra_depth: usize,
    budget: &mut Budget,
) -> Result<(usize, usize), String> {
    let bytes = operand
        .text
        .len()
        .checked_add(extra_bytes)
        .ok_or("expanded expression exceeds exact arithmetic budget")?;
    let tokens = operand
        .tokens
        .checked_add(extra_tokens)
        .ok_or("expression arithmetic budget")?;
    let depth = operand
        .depth
        .checked_add(extra_depth)
        .ok_or("expression nesting budget")?;
    budget.check_node(bytes, tokens, depth)?;
    Ok((tokens, depth))
}

fn lower_unary(
    fun: UnOp,
    operand: &Lowered,
    binding_ty: &ValueType,
    budget: &mut Budget,
) -> Result<Lowered, String> {
    match fun {
        UnOp::Not => {
            demand(
                operand.ty == ValueType::Bool && *binding_ty == ValueType::Bool,
                "invalid Boolean negation",
            )?;
            let (tokens, depth) = charge_unary(operand, 5, 3, 1, budget)?;
            Ok(Lowered {
                text: format!("not({})", operand.text),
                ty: ValueType::Bool,
                form: Form::Not,
                tokens,
                depth,
            })
        }
        UnOp::Neg => {
            demand_numeric_same_unit(&operand.ty, binding_ty)?;
            let wrap = operand.form != Form::Atom;
            let (extra_bytes, extra_tokens, extra_depth) = if wrap { (3, 3, 2) } else { (1, 1, 1) };
            let (tokens, depth) =
                charge_unary(operand, extra_bytes, extra_tokens, extra_depth, budget)?;
            let text = if wrap {
                format!("-({})", operand.text)
            } else {
                format!("-{}", operand.text)
            };
            Ok(Lowered {
                text,
                ty: binding_ty.clone(),
                form: Form::Neg,
                tokens,
                depth,
            })
        }
        UnOp::Abs | UnOp::IsSome | UnOp::Len | UnOp::Trim => {
            Err("unsupported unary Core operation".into())
        }
    }
}

fn lower_compare(
    operator: &'static str,
    allow_bool: bool,
    left: &Lowered,
    right: &Lowered,
    binding_ty: &ValueType,
    budget: &mut Budget,
) -> Result<Lowered, String> {
    demand(*binding_ty == ValueType::Bool, "comparison must be Boolean")?;
    if !(allow_bool && left.ty == ValueType::Bool && right.ty == ValueType::Bool) {
        demand_numeric_same_unit(&left.ty, &right.ty)?;
    }
    combine_binary(
        left,
        right,
        BinarySpec {
            operator,
            left: Wrap::when(!matches!(left.form, Form::Atom | Form::Neg | Form::Add)),
            right: Wrap::when(!matches!(right.form, Form::Atom | Form::Neg | Form::Add)),
            form: Form::Compare,
        },
        ValueType::Bool,
        budget,
    )
}

fn lower_binary(
    fun: BinOp,
    left: &Lowered,
    right: &Lowered,
    binding_ty: &ValueType,
    budget: &mut Budget,
) -> Result<Lowered, String> {
    match fun {
        BinOp::Add | BinOp::Sub => {
            demand_numeric_same_unit(&left.ty, &right.ty)?;
            demand_numeric_same_unit(&left.ty, binding_ty)?;
            let operator = if fun == BinOp::Add { "+" } else { "-" };
            combine_binary(
                left,
                right,
                BinarySpec {
                    operator,
                    left: Wrap::Plain,
                    right: Wrap::when(right.form != Form::Atom),
                    form: Form::Add,
                },
                binding_ty.clone(),
                budget,
            )
        }
        BinOp::Eq => lower_compare("==", true, left, right, binding_ty, budget),
        BinOp::Ne => lower_compare("!=", true, left, right, binding_ty, budget),
        BinOp::Lt => lower_compare("<", false, left, right, binding_ty, budget),
        BinOp::Le => lower_compare("<=", false, left, right, binding_ty, budget),
        BinOp::Gt => lower_compare(">", false, left, right, binding_ty, budget),
        BinOp::Ge => lower_compare(">=", false, left, right, binding_ty, budget),
        BinOp::And | BinOp::Or => {
            demand(
                left.ty == ValueType::Bool
                    && right.ty == ValueType::Bool
                    && *binding_ty == ValueType::Bool,
                "Boolean connective requires Boolean operands",
            )?;
            let (operator, conflict, form) = if fun == BinOp::And {
                ("and", Form::Or, Form::And)
            } else {
                ("or", Form::And, Form::Or)
            };
            combine_binary(
                left,
                right,
                BinarySpec {
                    operator,
                    left: Wrap::when(left.form == conflict),
                    right: Wrap::when(right.form == conflict),
                    form,
                },
                ValueType::Bool,
                budget,
            )
        }
        BinOp::Mul | BinOp::Min | BinOp::TryMul | BinOp::NearestQuotients | BinOp::Max => {
            Err("unsupported binary Core operation".into())
        }
    }
}

fn demand_numeric_same_unit(left: &ValueType, right: &ValueType) -> Result<(), String> {
    match (left, right) {
        (
            ValueType::Numeric {
                unit: left_unit, ..
            },
            ValueType::Numeric {
                unit: right_unit, ..
            },
        ) if left_unit == right_unit => Ok(()),
        (
            ValueType::Bool | ValueType::Numeric { .. },
            ValueType::Bool | ValueType::Numeric { .. },
        ) => Err("incompatible numeric or unit types".into()),
    }
}

fn combine_binary(
    left: &Lowered,
    right: &Lowered,
    spec: BinarySpec,
    ty: ValueType,
    budget: &mut Budget,
) -> Result<Lowered, String> {
    let left_extra = spec.left.extra_tokens();
    let right_extra = spec.right.extra_tokens();
    let left_depth = left
        .depth
        .checked_add(spec.left.extra_depth())
        .ok_or("expression nesting budget")?;
    let right_depth = right
        .depth
        .checked_add(spec.right.extra_depth())
        .ok_or("expression nesting budget")?;
    let depth = left_depth.max(right_depth);
    let bytes = left
        .text
        .len()
        .checked_add(left_extra)
        .and_then(|sum| sum.checked_add(2))
        .and_then(|sum| sum.checked_add(spec.operator.len()))
        .and_then(|sum| sum.checked_add(right.text.len()))
        .and_then(|sum| sum.checked_add(right_extra))
        .ok_or("expanded expression exceeds exact arithmetic budget")?;
    let tokens = left
        .tokens
        .checked_add(left_extra)
        .and_then(|sum| sum.checked_add(1))
        .and_then(|sum| sum.checked_add(right.tokens))
        .and_then(|sum| sum.checked_add(right_extra))
        .ok_or("expression arithmetic budget")?;
    budget.check_node(bytes, tokens, depth)?;
    let mut text = String::with_capacity(bytes);
    push_wrapped(&mut text, &left.text, spec.left);
    text.push(' ');
    text.push_str(spec.operator);
    text.push(' ');
    push_wrapped(&mut text, &right.text, spec.right);
    Ok(Lowered {
        text,
        ty,
        form: spec.form,
        tokens,
        depth,
    })
}

fn push_wrapped(out: &mut String, text: &str, wrap: Wrap) {
    match wrap {
        Wrap::Plain => out.push_str(text),
        Wrap::Parens => {
            out.push('(');
            out.push_str(text);
            out.push(')');
        }
    }
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_reserved_word(word: &str) -> bool {
    matches!(word, "and" | "or" | "not" | "true" | "false")
}

fn record_leaf_depth(
    active_depth: usize,
    unary_depth: &mut usize,
    max_depth: &mut usize,
) -> Result<(), String> {
    let leaf_depth = active_depth
        .checked_add(*unary_depth)
        .and_then(|depth| depth.checked_add(1))
        .filter(|depth| *depth <= MAX_DEPTH)
        .ok_or("expression nesting budget")?;
    *max_depth = (*max_depth).max(leaf_depth);
    *unary_depth = 0;
    Ok(())
}

fn scan_leaf(trimmed: &str, bytes: &[u8], pos: &mut usize, byte: u8) -> Result<(), String> {
    if is_ident_start(byte) {
        let start = *pos;
        while bytes.get(*pos).copied().is_some_and(is_ident_continue) {
            *pos = pos.checked_add(1).ok_or("substitution boundary")?;
        }
        let word = trimmed
            .get(start..*pos)
            .ok_or("unsupported field substitution")?;
        demand(!is_reserved_word(word), "unsupported field substitution")
    } else if byte.is_ascii_digit() {
        while bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
            *pos = pos.checked_add(1).ok_or("substitution boundary")?;
        }
        Ok(())
    } else {
        Err("unsupported field substitution".into())
    }
}

fn measure_substitution(raw: &str) -> Result<(String, Form, usize, usize), String> {
    let trimmed = raw.trim();
    demand(
        !trimmed.is_empty() && trimmed.len() <= MAX_OUTPUT_BYTES,
        "expanded expression exceeds exact arithmetic budget",
    )?;
    let bytes = trimmed.as_bytes();
    let mut pos = 0_usize;
    let mut tokens = 0_usize;
    let mut active_depth = 0_usize;
    let mut unary_depth = 0_usize;
    let mut max_depth = 0_usize;
    let mut expect_operand = true;
    let mut paren_stack: Vec<usize> = Vec::new();
    let mut first_was_open = false;
    let mut first_was_minus = false;
    let mut closed_first_early = false;
    let mut saw_top_level_binary = false;

    while let Some(&byte) = bytes.get(pos) {
        if byte.is_ascii_whitespace() {
            pos = pos.checked_add(1).ok_or("substitution boundary")?;
            continue;
        }
        tokens = tokens
            .checked_add(1)
            .filter(|count| *count <= MAX_TOKENS)
            .ok_or("expression arithmetic budget")?;
        if byte == b'(' {
            demand(expect_operand, "unsupported field substitution")?;
            if tokens == 1 {
                first_was_open = true;
            }
            paren_stack.push(unary_depth);
            active_depth = active_depth
                .checked_add(1)
                .and_then(|depth| depth.checked_add(unary_depth))
                .filter(|depth| *depth <= MAX_DEPTH)
                .ok_or("expression nesting budget")?;
            unary_depth = 0;
            pos = pos.checked_add(1).ok_or("substitution boundary")?;
        } else if byte == b')' {
            demand(!expect_operand, "unsupported field substitution")?;
            let saved_unary = paren_stack.pop().ok_or("unsupported field substitution")?;
            active_depth = active_depth
                .checked_sub(1)
                .and_then(|depth| depth.checked_sub(saved_unary))
                .ok_or("expression nesting budget")?;
            pos = pos.checked_add(1).ok_or("substitution boundary")?;
            if paren_stack.is_empty() && pos < bytes.len() {
                closed_first_early = true;
            }
        } else if byte == b'+' || byte == b'-' {
            if expect_operand {
                demand(
                    byte == b'-' && unary_depth == 0,
                    "unsupported field substitution",
                )?;
                if tokens == 1 {
                    first_was_minus = true;
                }
                unary_depth = 1;
                demand(
                    active_depth
                        .checked_add(unary_depth)
                        .is_some_and(|sum| sum <= MAX_DEPTH),
                    "expression nesting budget",
                )?;
            } else {
                if paren_stack.is_empty() {
                    saw_top_level_binary = true;
                }
                expect_operand = true;
            }
            pos = pos.checked_add(1).ok_or("substitution boundary")?;
        } else {
            demand(expect_operand, "unsupported field substitution")?;
            scan_leaf(trimmed, bytes, &mut pos, byte)?;
            record_leaf_depth(active_depth, &mut unary_depth, &mut max_depth)?;
            expect_operand = false;
        }
    }

    demand(
        !expect_operand && paren_stack.is_empty() && tokens > 0,
        "unsupported field substitution",
    )?;
    let form = if tokens == 1 || (first_was_open && !closed_first_early) {
        Form::Atom
    } else if first_was_minus && !saw_top_level_binary {
        Form::Neg
    } else {
        Form::Add
    };
    Ok((trimmed.to_owned(), form, tokens, max_depth))
}
