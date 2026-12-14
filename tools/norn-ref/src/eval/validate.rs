use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

use super::{Context, tally};
use crate::decimal::MAX_DEC_SCALE;
use crate::ir::{
    Arm, Block, Literal, MAX_SCALED_SCALE, MAX_TAKE_SCALARS, MAX_TOKENS_CAP, Op, Program, ScaledOp,
};
use crate::value::{Ty, UnitRef, Value};
use crate::{Fault, Result, ensure, tzdb};

#[derive(Clone)]
struct BindingInfo {
    ty: Ty,
    source_ty: Option<Ty>,
    dst_policy_text_const: bool,
}

fn valid_dst_policy_enum(values: &[String]) -> bool {
    !values.is_empty() && values.iter().all(|m| tzdb::is_valid_policy(m))
}

fn validate_text_binding(info: &BindingInfo) -> Result<()> {
    ensure(
        matches!(info.ty, Ty::Text { .. })
            && info
                .source_ty
                .as_ref()
                .is_none_or(|s| matches!(s, Ty::Text { .. })),
        "type",
    )
}

fn validate_dst_policy_binding(info: &BindingInfo) -> Result<()> {
    ensure(
        match (&info.ty, &info.source_ty) {
            (Ty::Text { .. }, None) => info.dst_policy_text_const,
            (Ty::Enum { values }, None) => valid_dst_policy_enum(values),
            (Ty::Enum { values }, Some(Ty::Enum { values: src })) => {
                valid_dst_policy_enum(values) && valid_dst_policy_enum(src)
            }
            _ => false,
        },
        "type",
    )
}

fn check_const(ty: &Ty, value: &Literal) -> Result<()> {
    match (ty, value) {
        (Ty::Enum { values }, Literal::Enum(m)) => ensure(values.contains(m), "type"),
        (Ty::Enum { .. }, _) | (_, Literal::Enum(_)) => Err(Fault::Code("type")),
        _ => Ok(()),
    }
}

fn scaled_unit<'a>(fun: ScaledOp, lhs: &'a Ty, rhs: &'a Ty) -> Result<Option<&'a UnitRef>> {
    match (fun, lhs.unit(), rhs.unit()) {
        (ScaledOp::Add | ScaledOp::Subtract, l, r) if l == r => Ok(l),
        (ScaledOp::Multiply, u, None)
        | (ScaledOp::Multiply, None, u)
        | (ScaledOp::Divide, u, None) => Ok(u),
        (ScaledOp::Divide, Some(l), Some(r)) if l == r => Ok(None),
        _ => Err(Fault::Code("type")),
    }
}

pub(super) fn validate_scaled_output(value: &Value) -> Result<()> {
    let mut cur = value;
    while let Value::Option(Some(inner)) = cur {
        cur = inner.as_ref();
    }
    match cur {
        Value::Dec(dec) => dec.validate_scaled(),
        _ => Err(Fault::Code("type")),
    }
}

fn walk_arms(arms: &[Arm], mut f: impl FnMut(&Block) -> Result<()>) -> Result<()> {
    for arm in arms {
        if let Some(g) = &arm.guard {
            f(g)?;
        }
        f(&arm.body)?;
    }
    Ok(())
}

struct Validator<'a> {
    program: &'a Program,
    visited_tables: BTreeSet<usize>,
}

impl Validator<'_> {
    fn block(
        &mut self,
        block: &Block,
        outer: &BTreeMap<u32, BindingInfo>,
        depth: u8,
    ) -> Result<()> {
        ensure(depth < 64, "nesting")?;
        let mut env = outer.clone();
        for b in &block.lets {
            let get = |id: u32| env.get(&id).ok_or(Fault::Code("unbound"));
            let mut source_ty = None;
            match &b.op {
                Op::Const { value } => check_const(&b.ty, value)?,
                Op::Param { param } => {
                    source_ty = Some(
                        self.program
                            .params
                            .get(*param)
                            .ok_or(Fault::Code("param"))?
                            .ty
                            .clone(),
                    );
                }
                Op::Take { count, .. } => ensure(*count <= MAX_TAKE_SCALARS, "type")?,
                Op::Tokens {
                    text,
                    max_count,
                    max_bytes,
                } => {
                    ensure(
                        *max_count <= MAX_TOKENS_CAP && *max_bytes <= MAX_TOKENS_CAP,
                        "type",
                    )?;
                    validate_text_binding(get(*text)?)?;
                    ensure(
                        matches!(&b.ty, Ty::List { elem, .. } if matches!(**elem, Ty::Text { .. })),
                        "type",
                    )?;
                }
                Op::Bin { fun, lhs, rhs }
                    if matches!(fun.as_str(), "try-mul" | "nearest-quotients") =>
                {
                    let (l, r) = (&get(*lhs)?.ty, &get(*rhs)?.ty);
                    let (Some(a), Some(c)) = (l.decimal_scale(), r.decimal_scale()) else {
                        return Err(Fault::Code("type"));
                    };
                    if fun == "try-mul" {
                        ensure(a.checked_add(c).is_some_and(|s| s <= MAX_DEC_SCALE), "type")?;
                        let unit = scaled_unit(ScaledOp::Multiply, l, r)?;
                        ensure(
                            matches!(&b.ty, Ty::Option { inner } if inner.accepts_decimal_with_unit(unit)),
                            "type",
                        )?;
                    } else {
                        ensure(
                            a <= MAX_DEC_SCALE
                                && a == c
                                && l.unit() == r.unit()
                                && b.ty.accepts_decimal_list(),
                            "type",
                        )?;
                    }
                }
                Op::ListConcat { lhs, rhs } => {
                    let (
                        Ty::List { elem: le, .. },
                        Ty::List { elem: re, .. },
                        Ty::List { elem: te, .. },
                    ) = (&get(*lhs)?.ty, &get(*rhs)?.ty, &b.ty)
                    else {
                        return Err(Fault::Code("type"));
                    };
                    ensure(le.joinable(re) && le.fits(te) && re.fits(te), "type")?;
                }
                Op::ScaledBinary {
                    fun,
                    lhs,
                    rhs,
                    scale,
                    ..
                } => {
                    ensure(*scale <= MAX_SCALED_SCALE, "type")?;
                    let (l, r) = (&get(*lhs)?.ty, &get(*rhs)?.ty);
                    ensure(l.is_numeric() && r.is_numeric(), "type")?;
                    ensure(
                        b.ty.accepts_decimal_with_unit(scaled_unit(*fun, l, r)?),
                        "type",
                    )?;
                }
                Op::Tally {
                    list,
                    filter,
                    measure,
                } => {
                    tally::plan(*list, filter.as_ref(), measure, &b.ty, |id| {
                        get(id).map(|i| &i.ty)
                    })?;
                }
                Op::ResolveLocalTimestamp {
                    local,
                    zone,
                    policy,
                } => {
                    validate_text_binding(get(*local)?)?;
                    validate_text_binding(get(*zone)?)?;
                    validate_dst_policy_binding(get(*policy)?)?;
                }
                Op::SecondsBetween { from, to } => ensure(
                    matches!(get(*from)?.ty, Ty::Instant)
                        && matches!(get(*to)?.ty, Ty::Instant)
                        && b.ty.accepts_decimal_with_unit(None),
                    "type",
                )?,
                Op::If {
                    then, otherwise, ..
                } => {
                    self.block(then, &env, depth + 1)?;
                    self.block(otherwise, &env, depth + 1)?;
                }
                Op::Match { table, .. } => {
                    let program = self.program;
                    if let Some(td) = program.tables.get(*table) {
                        self.visited_tables.insert(*table);
                        walk_arms(&td.arms, |blk| self.block(blk, &env, depth + 1))?;
                    }
                }
                Op::Fold {
                    list,
                    acc,
                    elem,
                    step,
                    ..
                } => {
                    let mut step_env = env.clone();
                    step_env.insert(
                        *acc,
                        BindingInfo {
                            ty: b.ty.clone(),
                            source_ty: None,
                            dst_policy_text_const: false,
                        },
                    );
                    if let Some(info) = env.get(list)
                        && let Ty::List { elem: ety, .. } = &info.ty
                    {
                        let esrc = info.source_ty.as_ref().map(|s| match s {
                            Ty::List { elem: se, .. } => se.as_ref().clone(),
                            other => other.clone(),
                        });
                        step_env.insert(
                            *elem,
                            BindingInfo {
                                ty: ety.as_ref().clone(),
                                source_ty: esrc,
                                dst_policy_text_const: false,
                            },
                        );
                    }
                    self.block(step, &step_env, depth + 1)?;
                }
                _ => {}
            }
            let dst_const =
                matches!(&b.op, Op::Const { value: Literal::Text(t) } if tzdb::is_valid_policy(t));
            env.insert(
                b.id,
                BindingInfo {
                    ty: b.ty.clone(),
                    source_ty,
                    dst_policy_text_const: dst_const,
                },
            );
        }
        Ok(())
    }
}

pub(super) fn validate_program(program: &Program) -> Result<()> {
    let empty = BTreeMap::new();
    let mut v = Validator {
        program,
        visited_tables: BTreeSet::new(),
    };
    v.block(&program.body, &empty, 0)?;
    for (index, table) in program.tables.iter().enumerate() {
        if !BTreeSet::contains(&v.visited_tables, &index) {
            walk_arms(&table.arms, |b| v.block(b, &empty, 0))?;
        }
    }
    Ok(())
}

fn ty_contains_enum(ty: &Ty) -> bool {
    match ty {
        Ty::Enum { .. } => true,
        Ty::Option { inner } | Ty::List { elem: inner, .. } => ty_contains_enum(inner),
        Ty::Record { members } => members.values().any(ty_contains_enum),
        _ => false,
    }
}

fn validate_persisted_enum(ty: &Ty, raw: &Json) -> Result<()> {
    match ty {
        Ty::Enum { .. } => ty.read(raw).map(|_| ()),
        Ty::Option { inner } => {
            if raw.is_null() {
                Ok(())
            } else {
                validate_persisted_enum(inner, raw)
            }
        }
        Ty::List { elem, .. } => raw
            .as_array()
            .ok_or(Fault::Code("type"))?
            .iter()
            .try_for_each(|item| validate_persisted_enum(elem, item)),
        Ty::Record { members } => {
            let fields = raw.as_object().ok_or(Fault::Code("type"))?;
            ensure(members.len() == fields.len(), "type")?;
            for (name, mty) in members {
                let raw_field = fields.get(name).ok_or(Fault::Code("type"))?;
                if ty_contains_enum(mty) {
                    validate_persisted_enum(mty, raw_field)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_block_enums(block: &Block, ctx: &Context<'_>, depth: u8) -> Result<()> {
    ensure(depth < 64, "nesting")?;
    for b in &block.lets {
        match &b.op {
            Op::Read { path } if ty_contains_enum(&b.ty) => {
                if let Some(raw) = (ctx.read)(path).ok().flatten() {
                    validate_persisted_enum(&b.ty, &raw)?;
                }
            }
            Op::ReadSetting { key, .. } if ty_contains_enum(&b.ty) => {
                for entry in ctx.settings.iter().filter(|s| s.key == *key) {
                    if ty_contains_enum(&entry.ty) {
                        validate_persisted_enum(&entry.ty, &entry.value)?;
                    }
                    validate_persisted_enum(&b.ty, &entry.value)?;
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
        walk_arms(&table.arms, |b| validate_block_enums(b, ctx, 0))?;
    }
    Ok(())
}
