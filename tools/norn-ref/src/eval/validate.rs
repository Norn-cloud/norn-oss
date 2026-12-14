use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

use super::{Context, tally};
use crate::decimal::MAX_DEC_SCALE;
use crate::ir::{
    Block, Literal, MAX_SCALED_SCALE, MAX_TAKE_SCALARS, MAX_TOKENS_CAP, Op, Program, ScaledOp,
};
use crate::value::{Ty, UnitRef, Value};
use crate::{Fault, Result, tzdb};

#[derive(Clone)]
struct BindingInfo {
    ty: Ty,
    source_ty: Option<Ty>,
    dst_policy_text_const: bool,
}

pub(super) fn is_dst_policy_text_const(op: &Op) -> bool {
    let Op::Const { value } = op else {
        return false;
    };
    matches!(value, Literal::Text(text) if tzdb::is_valid_policy(text))
}

pub(super) fn valid_dst_policy_enum(values: &[String]) -> bool {
    !values.is_empty() && values.iter().all(|member| tzdb::is_valid_policy(member))
}

fn validate_text_binding(info: &BindingInfo) -> Result<()> {
    if matches!(info.ty, Ty::Text { .. })
        && info
            .source_ty
            .as_ref()
            .is_none_or(|source| matches!(source, Ty::Text { .. }))
    {
        Ok(())
    } else {
        Err(Fault::Code("type"))
    }
}

fn validate_dst_policy_binding(info: &BindingInfo) -> Result<()> {
    match (&info.ty, &info.source_ty) {
        (Ty::Text { .. }, None) if info.dst_policy_text_const => Ok(()),
        (Ty::Enum { values }, None) if valid_dst_policy_enum(values) => Ok(()),
        (Ty::Enum { values }, Some(Ty::Enum { values: source }))
            if valid_dst_policy_enum(values) && valid_dst_policy_enum(source) =>
        {
            Ok(())
        }
        _ => Err(Fault::Code("type")),
    }
}

fn validate_seconds_between_ops(
    env: &BTreeMap<u32, BindingInfo>,
    ty: &Ty,
    ids: [u32; 2],
) -> Result<()> {
    for id in ids {
        let info = env.get(&id).ok_or(Fault::Code("unbound"))?;
        if !matches!(info.ty, Ty::Instant) {
            return Err(Fault::Code("type"));
        }
    }
    if ty.accepts_decimal_with_unit(None) {
        Ok(())
    } else {
        Err(Fault::Code("type"))
    }
}

pub(super) fn tokens_caps(caps: [u32; 2]) -> Result<[usize; 2]> {
    let [count, bytes] = caps;
    if count > MAX_TOKENS_CAP || bytes > MAX_TOKENS_CAP {
        return Err(Fault::Code("type"));
    }
    let widen = |cap: u32| usize::try_from(cap).map_err(Fault::number("type"));
    Ok([widen(count)?, widen(bytes)?])
}

fn validate_tokens_ops(
    env: &BTreeMap<u32, BindingInfo>,
    ty: &Ty,
    text: u32,
    caps: [u32; 2],
) -> Result<()> {
    tokens_caps(caps)?;
    validate_text_binding(env.get(&text).ok_or(Fault::Code("unbound"))?)?;
    match ty {
        Ty::List { elem, .. } if matches!(**elem, Ty::Text { .. }) => Ok(()),
        _ => Err(Fault::Code("type")),
    }
}

fn validate_resolve_ops(env: &BTreeMap<u32, BindingInfo>, ids: [u32; 3]) -> Result<()> {
    let [local, zone, policy] = ids;
    let local = env.get(&local).ok_or(Fault::Code("unbound"))?;
    let zone = env.get(&zone).ok_or(Fault::Code("unbound"))?;
    let policy = env.get(&policy).ok_or(Fault::Code("unbound"))?;
    validate_text_binding(local)?;
    validate_text_binding(zone)?;
    validate_dst_policy_binding(policy)
}

fn scaled_unit<'a>(fun: ScaledOp, lhs: &'a Ty, rhs: &'a Ty) -> Result<Option<&'a UnitRef>> {
    let (left_unit, right_unit) = (lhs.unit(), rhs.unit());
    match fun {
        ScaledOp::Add | ScaledOp::Subtract => {
            if left_unit == right_unit {
                Ok(left_unit)
            } else {
                Err(Fault::Code("type"))
            }
        }
        ScaledOp::Multiply => match (left_unit, right_unit) {
            (Some(_), Some(_)) => Err(Fault::Code("type")),
            (unit, None) | (None, unit) => Ok(unit),
        },
        ScaledOp::Divide => match (left_unit, right_unit) {
            (unit, None) => Ok(unit),
            (Some(left), Some(right)) if left == right => Ok(None),
            _ => Err(Fault::Code("type")),
        },
    }
}

pub(super) fn validate_list_concat_types(left: &Ty, right: &Ty, ty: &Ty) -> Result<()> {
    let Ty::List {
        elem: target_elem, ..
    } = ty
    else {
        return Err(Fault::Code("type"));
    };
    let (
        Ty::List {
            elem: left_elem, ..
        },
        Ty::List {
            elem: right_elem, ..
        },
    ) = (left, right)
    else {
        return Err(Fault::Code("type"));
    };
    if !left_elem.joinable(right_elem)
        || !left_elem.fits(target_elem)
        || !right_elem.fits(target_elem)
    {
        return Err(Fault::Code("type"));
    }
    Ok(())
}

fn validate_list_concat_ops(
    env: &BTreeMap<u32, BindingInfo>,
    ty: &Ty,
    lhs: u32,
    rhs: u32,
) -> Result<()> {
    let left = env.get(&lhs).ok_or(Fault::Code("unbound"))?;
    let right = env.get(&rhs).ok_or(Fault::Code("unbound"))?;
    validate_list_concat_types(&left.ty, &right.ty, ty)
}

pub(super) fn validate_try_mul_types(left: &Ty, right: &Ty, ty: &Ty) -> Result<()> {
    let (Some(a), Some(b)) = (left.decimal_scale(), right.decimal_scale()) else {
        return Err(Fault::Code("type"));
    };
    if a.checked_add(b).is_none_or(|sum| sum > MAX_DEC_SCALE) {
        return Err(Fault::Code("type"));
    }
    let unit = match (left.unit(), right.unit()) {
        (Some(_), Some(_)) => return Err(Fault::Code("type")),
        (unit, None) | (None, unit) => unit,
    };
    match ty {
        Ty::Option { inner } if inner.accepts_decimal_with_unit(unit) => Ok(()),
        _ => Err(Fault::Code("type")),
    }
}

fn validate_try_mul_ops(
    env: &BTreeMap<u32, BindingInfo>,
    ty: &Ty,
    lhs: u32,
    rhs: u32,
) -> Result<()> {
    let left = env.get(&lhs).ok_or(Fault::Code("unbound"))?;
    let right = env.get(&rhs).ok_or(Fault::Code("unbound"))?;
    validate_try_mul_types(&left.ty, &right.ty, ty)
}

pub(super) fn validate_nearest_quotients_types(left: &Ty, right: &Ty, ty: &Ty) -> Result<u8> {
    let (Some(a), Some(b)) = (left.decimal_scale(), right.decimal_scale()) else {
        return Err(Fault::Code("type"));
    };
    if a > MAX_DEC_SCALE || a != b || left.unit() != right.unit() {
        return Err(Fault::Code("type"));
    }
    if !ty.accepts_decimal_list() {
        return Err(Fault::Code("type"));
    }
    Ok(a)
}

fn validate_nearest_quotients_ops(
    env: &BTreeMap<u32, BindingInfo>,
    ty: &Ty,
    lhs: u32,
    rhs: u32,
) -> Result<()> {
    let left = env.get(&lhs).ok_or(Fault::Code("unbound"))?;
    let right = env.get(&rhs).ok_or(Fault::Code("unbound"))?;
    validate_nearest_quotients_types(&left.ty, &right.ty, ty)?;
    Ok(())
}

pub(super) fn validate_scaled_binary_types(
    fun: ScaledOp,
    left: &Ty,
    right: &Ty,
    ty: &Ty,
    scale: u8,
) -> Result<()> {
    if scale > MAX_SCALED_SCALE || !left.is_numeric() || !right.is_numeric() {
        return Err(Fault::Code("type"));
    }
    let unit = scaled_unit(fun, left, right)?;
    if !ty.accepts_decimal_with_unit(unit) {
        return Err(Fault::Code("type"));
    }
    Ok(())
}

fn validate_scaled_binary_ops(
    env: &BTreeMap<u32, BindingInfo>,
    ty: &Ty,
    fun: ScaledOp,
    operands: (u32, u32),
    scale: u8,
) -> Result<()> {
    if scale > MAX_SCALED_SCALE {
        return Err(Fault::Code("type"));
    }
    let (lhs, rhs) = operands;
    let left = env.get(&lhs).ok_or(Fault::Code("unbound"))?;
    let right = env.get(&rhs).ok_or(Fault::Code("unbound"))?;
    validate_scaled_binary_types(fun, &left.ty, &right.ty, ty, scale)
}

pub(super) fn validate_scaled_output(value: &Value) -> Result<()> {
    let mut current = value;
    while let Value::Option(Some(inner)) = current {
        current = inner.as_ref();
    }
    match current {
        Value::Dec(dec) => dec.validate_scaled(),
        _ => Err(Fault::Code("type")),
    }
}

struct Validator<'a> {
    program: &'a Program,
    visited_tables: BTreeSet<usize>,
}

impl Validator<'_> {
    fn block(
        &mut self,
        block: &Block,
        outer_env: &BTreeMap<u32, BindingInfo>,
        depth: u8,
    ) -> Result<()> {
        if depth >= 64 {
            return Err(Fault::Code("nesting"));
        }
        let mut env = outer_env.clone();
        for binding in &block.lets {
            let mut source_ty = None;
            match &binding.op {
                Op::Const { value } => match (&binding.ty, value) {
                    (Ty::Enum { values }, Literal::Enum(member)) if values.contains(member) => {}
                    (Ty::Enum { .. }, _) | (_, Literal::Enum(_)) => {
                        return Err(Fault::Code("type"));
                    }
                    _ => {}
                },
                Op::Param { param } => {
                    let declared = self
                        .program
                        .params
                        .get(*param)
                        .ok_or(Fault::Code("param"))?;
                    source_ty = Some(declared.ty.clone());
                }
                Op::Take { count, .. } if *count > MAX_TAKE_SCALARS => {
                    return Err(Fault::Code("type"));
                }
                Op::Tokens {
                    text,
                    max_count,
                    max_bytes,
                } => validate_tokens_ops(&env, &binding.ty, *text, [*max_count, *max_bytes])?,
                Op::Bin { fun, lhs, rhs } => match fun.as_str() {
                    "try-mul" => validate_try_mul_ops(&env, &binding.ty, *lhs, *rhs)?,
                    "nearest-quotients" => {
                        validate_nearest_quotients_ops(&env, &binding.ty, *lhs, *rhs)?;
                    }
                    _ => {}
                },
                Op::ListConcat { lhs, rhs } => {
                    validate_list_concat_ops(&env, &binding.ty, *lhs, *rhs)?;
                }
                Op::ScaledBinary {
                    fun,
                    lhs,
                    rhs,
                    scale,
                    ..
                } => {
                    validate_scaled_binary_ops(&env, &binding.ty, *fun, (*lhs, *rhs), *scale)?;
                }
                Op::Tally {
                    list,
                    filter,
                    measure,
                } => {
                    tally::plan(*list, filter.as_ref(), measure, &binding.ty, |id| {
                        env.get(&id)
                            .map(|info| &info.ty)
                            .ok_or(Fault::Code("unbound"))
                    })?;
                }
                Op::ResolveLocalTimestamp {
                    local,
                    zone,
                    policy,
                } => validate_resolve_ops(&env, [*local, *zone, *policy])?,
                Op::SecondsBetween { from, to } => {
                    validate_seconds_between_ops(&env, &binding.ty, [*from, *to])?;
                }
                Op::If {
                    then, otherwise, ..
                } => {
                    self.block(then, &env, depth + 1)?;
                    self.block(otherwise, &env, depth + 1)?;
                }
                Op::Match { table, .. } => {
                    let program = self.program;
                    if let Some(table_def) = program.tables.get(*table) {
                        self.visited_tables.insert(*table);
                        for arm in &table_def.arms {
                            if let Some(guard) = &arm.guard {
                                self.block(guard, &env, depth + 1)?;
                            }
                            self.block(&arm.body, &env, depth + 1)?;
                        }
                    }
                }
                Op::Fold {
                    list,
                    init: _,
                    acc,
                    elem,
                    step,
                } => {
                    let mut step_env = env.clone();
                    step_env.insert(
                        *acc,
                        BindingInfo {
                            ty: binding.ty.clone(),
                            source_ty: None,
                            dst_policy_text_const: false,
                        },
                    );
                    if let Some(info) = env.get(list)
                        && let Ty::List { elem: elem_ty, .. } = &info.ty
                    {
                        let elem_source_ty = info.source_ty.as_ref().map(|source| match source {
                            Ty::List { elem: src_elem, .. } => src_elem.as_ref().clone(),
                            other => other.clone(),
                        });
                        step_env.insert(
                            *elem,
                            BindingInfo {
                                ty: elem_ty.as_ref().clone(),
                                source_ty: elem_source_ty,
                                dst_policy_text_const: false,
                            },
                        );
                    }
                    self.block(step, &step_env, depth + 1)?;
                }
                _ => {}
            }
            env.insert(
                binding.id,
                BindingInfo {
                    ty: binding.ty.clone(),
                    source_ty,
                    dst_policy_text_const: is_dst_policy_text_const(&binding.op),
                },
            );
        }
        Ok(())
    }
}

pub(super) fn validate_program(program: &Program) -> Result<()> {
    let empty = BTreeMap::new();
    let mut validator = Validator {
        program,
        visited_tables: BTreeSet::new(),
    };
    validator.block(&program.body, &empty, 0)?;
    for (index, table) in program.tables.iter().enumerate() {
        if validator.visited_tables.contains(&index) {
            continue;
        }
        for arm in &table.arms {
            if let Some(guard) = &arm.guard {
                validator.block(guard, &empty, 0)?;
            }
            validator.block(&arm.body, &empty, 0)?;
        }
    }
    Ok(())
}

fn ty_contains_enum(ty: &Ty) -> bool {
    match ty {
        Ty::Enum { .. } => true,
        Ty::Option { inner } | Ty::List { elem: inner, .. } => ty_contains_enum(inner),
        Ty::Record { members } => members.values().any(ty_contains_enum),
        Ty::Bool
        | Ty::Int { .. }
        | Ty::Decimal(_)
        | Ty::Quantity { .. }
        | Ty::Currency
        | Ty::Text { .. }
        | Ty::Instant
        | Ty::Duration
        | Ty::Date
        | Ty::JsonExt => false,
    }
}

fn validate_persisted_enum(ty: &Ty, raw: &Json) -> Result<()> {
    match ty {
        Ty::Enum { .. } => {
            ty.read(raw)?;
            Ok(())
        }
        Ty::Option { inner } => {
            if !raw.is_null() {
                validate_persisted_enum(inner, raw)?;
            }
            Ok(())
        }
        Ty::List { elem, .. } => {
            let items = raw.as_array().ok_or(Fault::Code("type"))?;
            for item in items {
                validate_persisted_enum(elem, item)?;
            }
            Ok(())
        }
        Ty::Record { members } => {
            let fields = raw.as_object().ok_or(Fault::Code("type"))?;
            if members.len() != fields.len() {
                return Err(Fault::Code("type"));
            }
            for (name, member_ty) in members {
                let field_raw = fields.get(name).ok_or(Fault::Code("type"))?;
                if ty_contains_enum(member_ty) {
                    validate_persisted_enum(member_ty, field_raw)?;
                }
            }
            Ok(())
        }
        Ty::Bool
        | Ty::Int { .. }
        | Ty::Decimal(_)
        | Ty::Quantity { .. }
        | Ty::Currency
        | Ty::Text { .. }
        | Ty::Instant
        | Ty::Duration
        | Ty::Date
        | Ty::JsonExt => Ok(()),
    }
}

fn validate_block_enums(block: &Block, ctx: &Context<'_>, depth: u8) -> Result<()> {
    if depth >= 64 {
        return Err(Fault::Code("nesting"));
    }
    for binding in &block.lets {
        match &binding.op {
            Op::Read { path } if ty_contains_enum(&binding.ty) => {
                if let Some(raw) = (ctx.peek_read)(path) {
                    validate_persisted_enum(&binding.ty, &raw)?;
                }
            }
            Op::ReadSetting { key, .. } if ty_contains_enum(&binding.ty) => {
                for entry in ctx.settings.iter().filter(|s| s.key == *key) {
                    if ty_contains_enum(&entry.ty) {
                        validate_persisted_enum(&entry.ty, &entry.value)?;
                    }
                    validate_persisted_enum(&binding.ty, &entry.value)?;
                }
            }
            Op::If {
                then, otherwise, ..
            } => {
                validate_block_enums(then, ctx, depth + 1)?;
                validate_block_enums(otherwise, ctx, depth + 1)?;
            }
            Op::Fold { step, .. } => validate_block_enums(step, ctx, depth + 1)?,
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn validate_persisted_enums(program: &Program, ctx: &Context<'_>) -> Result<()> {
    validate_block_enums(&program.body, ctx, 0)?;
    for table in &program.tables {
        for arm in &table.arms {
            if let Some(guard) = &arm.guard {
                validate_block_enums(guard, ctx, 0)?;
            }
            validate_block_enums(&arm.body, ctx, 0)?;
        }
    }
    Ok(())
}
