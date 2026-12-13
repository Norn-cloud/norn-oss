use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

use crate::decimal::Rounding;
use crate::ir::{
    Block, DateMode, Literal, MAX_SCALED_SCALE, MAX_TAKE_SCALARS, Op, Param, Path, Policy, Program,
    ScaledOp, Setting, Table,
};
use crate::value::{
    MAX_TEXT_BYTES, Ty, Value, charge_list_item, list_canonical_budget, text_weight,
};
use crate::{Fault, Result, calendar, decode, ops, tzdb};

const TZ_RESOLVE_COST: u64 = 16;
// Mirror value::MAX_LIST_ITEMS / norn-ir's hard collection item limit without linking the engine.
const MAX_LIST_ITEMS: usize = 10_000;

#[derive(Clone)]
struct Slot {
    value: Value,
    ty: Ty,
    dst_policy_text_const: bool,
}

type Registers = BTreeMap<u32, Slot>;
type Reader<'a> = dyn Fn(&Path) -> Result<Option<Json>> + 'a;
type PeekReader<'a> = dyn Fn(&Path) -> Option<Json> + 'a;

pub(crate) struct Context<'a> {
    pub input: &'a Json,
    pub read: &'a Reader<'a>,
    pub peek_read: &'a PeekReader<'a>,
    pub settings: &'a [Setting],
    pub today: Option<i32>,
}

fn effective_date(s: &str) -> Result<i32> {
    if s.contains('T') {
        i32::try_from(calendar::instant(s)?.div_euclid(calendar::DAY_NS))
            .map_err(Fault::number("date-overflow"))
    } else {
        calendar::date(s)
    }
}

impl Context<'_> {
    fn setting(&self, key: &str, date: Option<i32>, ty: &Ty) -> Result<Value> {
        let mut intervals = Vec::new();
        for entry in self.settings.iter().filter(|s| s.key == key) {
            let start = effective_date(&entry.effective_from)?;
            let end = entry
                .effective_to
                .as_deref()
                .map(effective_date)
                .transpose()?;
            if end.is_some_and(|e| e <= start) {
                return Err(Fault::Code("setting-overlap"));
            }
            intervals.push((start, end.unwrap_or(i32::MAX), entry));
        }
        intervals.sort_by_key(|i| i.0);
        if intervals.windows(2).any(|w| w[0].1 > w[1].0) {
            return Err(Fault::Code("setting-overlap"));
        }
        let target = date.or(self.today).ok_or(Fault::Code("date"))?;
        let found = intervals
            .iter()
            .find(|(from, to, _)| (*from..*to).contains(&target));
        if let Some((_, _, entry)) = found {
            return entry.ty.read(&entry.value);
        }
        if matches!(ty, Ty::Option { .. }) {
            Ok(Value::Option(None))
        } else {
            Err(Fault::Code("setting-missing"))
        }
    }
}

pub(crate) fn rule(raw: &Json, ctx: &Context<'_>, fuel: &mut u64) -> Result<Value> {
    let (core, output) = if raw.get("ruleVersion").is_some() {
        if raw["ruleVersion"] != "3" {
            return Err(Fault::Code("rule-version"));
        }
        if raw.get("body").is_some() {
            return Err(Fault::Code("rule-body"));
        }
        (&raw["program"], Some(decode::<Ty>(&raw["output"])?))
    } else {
        (raw, None)
    };
    let program: Program = decode(core)?;
    validate_program(&program)?;
    if output.is_some() {
        let declared: BTreeMap<String, Json> = decode(&raw["params"])?;
        let slots = core["params"]
            .as_array()
            .ok_or(Fault::Code("rule-params"))?;
        if !declared
            .iter()
            .map(|(name, ty)| (name.as_str(), ty))
            .eq(slots
                .iter()
                .map(|p| (p["name"].as_str().unwrap_or_default(), &p["ty"])))
        {
            return Err(Fault::Code("rule-params"));
        }
    }
    let params = program
        .params
        .iter()
        .map(|p| {
            p.ty.read(ctx.input.get(&p.name).ok_or(Fault::Code("missing-param"))?)
        })
        .collect::<Result<_>>()?;
    validate_persisted_enums(&program, ctx)?;
    let machine = Machine {
        params,
        param_defs: &program.params,
        tables: &program.tables,
        ctx,
    };
    let v = machine.block(&program.body, Registers::new(), fuel, 0)?;
    if let Some(ty) = output {
        ty.conform(v)
    } else {
        Ok(v)
    }
}

#[derive(Clone)]
struct BindingInfo {
    ty: Ty,
    source_ty: Option<Ty>,
    dst_policy_text_const: bool,
}

fn is_dst_policy_text_const(op: &Op) -> bool {
    let Op::Const { value } = op else {
        return false;
    };
    matches!(value, Literal::Text(text) if tzdb::is_valid_policy(text))
}

fn valid_dst_policy_enum(values: &[String]) -> bool {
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

fn validate_resolve_ops(env: &BTreeMap<u32, BindingInfo>, ids: [u32; 3]) -> Result<()> {
    let [local, zone, policy] = ids;
    let local = env.get(&local).ok_or(Fault::Code("unbound"))?;
    let zone = env.get(&zone).ok_or(Fault::Code("unbound"))?;
    let policy = env.get(&policy).ok_or(Fault::Code("unbound"))?;
    validate_text_binding(local)?;
    validate_text_binding(zone)?;
    validate_dst_policy_binding(policy)
}

fn scaled_unit<'a>(fun: ScaledOp, lhs: &'a Ty, rhs: &'a Ty) -> Result<Option<&'a Json>> {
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

fn validate_list_concat_types(left: &Ty, right: &Ty, ty: &Ty) -> Result<()> {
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

fn validate_scaled_binary_types(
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

fn validate_scaled_output(value: &Value) -> Result<()> {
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
                Op::ResolveLocalTimestamp {
                    local,
                    zone,
                    policy,
                } => validate_resolve_ops(&env, [*local, *zone, *policy])?,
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

fn validate_program(program: &Program) -> Result<()> {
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

fn validate_persisted_enums(program: &Program, ctx: &Context<'_>) -> Result<()> {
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

fn charge_units(fuel: &mut u64, units: u64) -> Result<()> {
    *fuel = fuel.checked_sub(units).ok_or(Fault::Code("out-of-fuel"))?;
    Ok(())
}

fn charge(fuel: &mut u64) -> Result<()> {
    charge_units(fuel, 1)
}

fn dst_policy_slot(slot: &Slot) -> Result<(&str, u64)> {
    match (&slot.ty, &slot.value) {
        (Ty::Text { .. }, Value::Text(text)) if slot.dst_policy_text_const => {
            Ok((text.as_str(), 1))
        }
        (Ty::Enum { values }, Value::Enum(member)) if valid_dst_policy_enum(values) => {
            Ok((member.as_str(), 1))
        }
        _ => Err(Fault::Code("type")),
    }
}

fn text_max_bytes(ty: &Ty) -> Result<usize> {
    if let Ty::Text { max_bytes } = ty {
        Ok((*max_bytes).min(MAX_TEXT_BYTES))
    } else {
        Err(Fault::Code("type"))
    }
}

// Static structural walk weight matching norn-core's Abs::weight formula under
// clamped hard limits (MAX_TEXT_BYTES, MAX_LIST_ITEMS). norn-ref keeps its
// 1-unit per-binding convention plus new-op extras rather than global cost
// parity with norn-core.
fn type_weight(ty: &Ty) -> u64 {
    match ty {
        Ty::Text { max_bytes } => text_weight(*max_bytes),
        Ty::Option { inner } => type_weight(inner).saturating_add(1),
        Ty::List { elem, max_len } => {
            let effective = u64::try_from((*max_len).min(MAX_LIST_ITEMS)).unwrap_or(u64::MAX);
            effective
                .saturating_mul(type_weight(elem))
                .saturating_add(1)
        }
        Ty::Record { members } => members
            .values()
            .fold(1_u64, |sum, member| sum.saturating_add(type_weight(member))),
        Ty::Bool
        | Ty::Int { .. }
        | Ty::Decimal(_)
        | Ty::Quantity { .. }
        | Ty::Currency
        | Ty::Enum { .. }
        | Ty::Instant
        | Ty::Duration
        | Ty::Date
        | Ty::JsonExt => 1,
    }
}

fn clamp_ty(ty: &Ty) -> Ty {
    match ty {
        Ty::Text { max_bytes } => Ty::Text {
            max_bytes: (*max_bytes).min(MAX_TEXT_BYTES),
        },
        Ty::Option { inner } => Ty::Option {
            inner: Box::new(clamp_ty(inner)),
        },
        Ty::List { elem, max_len } => Ty::List {
            elem: Box::new(clamp_ty(elem)),
            max_len: (*max_len).min(MAX_LIST_ITEMS),
        },
        Ty::Record { members } => Ty::Record {
            members: members
                .iter()
                .map(|(name, member)| (name.clone(), clamp_ty(member)))
                .collect(),
        },
        Ty::Bool
        | Ty::Int { .. }
        | Ty::Decimal(_)
        | Ty::Quantity { .. }
        | Ty::Currency
        | Ty::Enum { .. }
        | Ty::Instant
        | Ty::Duration
        | Ty::Date
        | Ty::JsonExt => ty.clone(),
    }
}

fn narrow_ty(inferred: &Ty, declared: &Ty) -> Ty {
    match (inferred, declared) {
        (Ty::Text { max_bytes: src }, Ty::Text { max_bytes: dst }) => Ty::Text {
            max_bytes: (*src).min(*dst).min(MAX_TEXT_BYTES),
        },
        (Ty::Option { inner: src }, Ty::Option { inner: dst }) => Ty::Option {
            inner: Box::new(narrow_ty(src, dst)),
        },
        (src, Ty::Option { inner: dst }) => Ty::Option {
            inner: Box::new(narrow_ty(src, dst)),
        },
        (
            Ty::List {
                elem: src_elem,
                max_len: src_len,
            },
            Ty::List {
                elem: dst_elem,
                max_len: dst_len,
            },
        ) => Ty::List {
            elem: Box::new(narrow_ty(src_elem, dst_elem)),
            max_len: (*src_len).min(*dst_len).min(MAX_LIST_ITEMS),
        },
        (Ty::Record { members: src }, Ty::Record { members: dst }) if src.keys().eq(dst.keys()) => {
            Ty::Record {
                members: src
                    .iter()
                    .zip(dst.values())
                    .map(|((name, src_ty), dst_ty)| (name.clone(), narrow_ty(src_ty, dst_ty)))
                    .collect(),
            }
        }
        _ => clamp_ty(declared),
    }
}

fn join_ty(left: &Ty, right: &Ty, declared: &Ty) -> Ty {
    match (left, right, declared) {
        (Ty::Text { max_bytes: a }, Ty::Text { max_bytes: b }, Ty::Text { max_bytes: cap }) => {
            Ty::Text {
                max_bytes: (*a).max(*b).min(*cap).min(MAX_TEXT_BYTES),
            }
        }
        (Ty::Option { inner: a }, Ty::Option { inner: b }, Ty::Option { inner: cap }) => {
            Ty::Option {
                inner: Box::new(join_ty(a, b, cap)),
            }
        }
        (
            Ty::List {
                elem: a_elem,
                max_len: a_len,
            },
            Ty::List {
                elem: b_elem,
                max_len: b_len,
            },
            Ty::List {
                elem: cap_elem,
                max_len: cap_len,
            },
        ) => Ty::List {
            elem: Box::new(join_ty(a_elem, b_elem, cap_elem)),
            max_len: (*a_len).max(*b_len).min(*cap_len).min(MAX_LIST_ITEMS),
        },
        (Ty::Record { members: a }, Ty::Record { members: b }, Ty::Record { members: cap })
            if a.keys().eq(b.keys()) && a.keys().eq(cap.keys()) =>
        {
            Ty::Record {
                members: a
                    .iter()
                    .zip(b.values())
                    .zip(cap.values())
                    .map(|(((name, a_ty), b_ty), cap_ty)| {
                        (name.clone(), join_ty(a_ty, b_ty, cap_ty))
                    })
                    .collect(),
            }
        }
        _ => clamp_ty(declared),
    }
}

fn effective_list_ty(items: &[u32], ty: &Ty, regs: &Registers) -> Ty {
    let Ty::List { elem, max_len } = ty else {
        return clamp_ty(ty);
    };
    let mut narrowed_elem: Option<Ty> = None;
    for id in items {
        if let Some(slot) = regs.get(id) {
            let item_ty = narrow_ty(&slot.ty, elem);
            narrowed_elem = Some(match narrowed_elem {
                Some(acc) => join_ty(&acc, &item_ty, elem),
                None => item_ty,
            });
        }
    }
    Ty::List {
        elem: Box::new(narrowed_elem.unwrap_or_else(|| clamp_ty(elem))),
        max_len: items.len().min(*max_len).min(MAX_LIST_ITEMS),
    }
}

fn effective_list_concat_ty(lhs: u32, rhs: u32, ty: &Ty, regs: &Registers) -> Ty {
    if let Ty::List { elem, max_len } = ty
        && let Some(left_slot) = regs.get(&lhs)
        && let Some(right_slot) = regs.get(&rhs)
        && let Ty::List {
            elem: left_elem,
            max_len: left_len,
        } = &left_slot.ty
        && let Ty::List {
            elem: right_elem,
            max_len: right_len,
        } = &right_slot.ty
    {
        let left_cap = (*left_len).min(MAX_LIST_ITEMS);
        let right_cap = (*right_len).min(MAX_LIST_ITEMS);
        let narrowed_elem = match (left_cap > 0, right_cap > 0) {
            (true, true) => {
                let fitted_left = narrow_ty(left_elem, elem);
                let fitted_right = narrow_ty(right_elem, elem);
                join_ty(&fitted_left, &fitted_right, elem)
            }
            (true, false) => narrow_ty(left_elem, elem),
            (false, true) => narrow_ty(right_elem, elem),
            (false, false) => clamp_ty(elem),
        };
        return Ty::List {
            elem: Box::new(narrowed_elem),
            max_len: left_cap
                .saturating_add(right_cap)
                .min(*max_len)
                .min(MAX_LIST_ITEMS),
        };
    }
    clamp_ty(ty)
}

fn effective_slot_ty(op: &Op, ty: &Ty, regs: &Registers, param_defs: &[Param]) -> Ty {
    match op {
        Op::Param { param } => param_defs
            .get(*param)
            .map_or_else(|| clamp_ty(ty), |def| narrow_ty(&def.ty, ty)),
        Op::Un { fun, arg } if fun == "trim" => regs
            .get(arg)
            .map_or_else(|| clamp_ty(ty), |slot| narrow_ty(&slot.ty, ty)),
        Op::Take { text, count } => {
            if let Some(slot) = regs.get(text)
                && let Ty::Text { max_bytes: src } = slot.ty
            {
                let limit = usize::try_from(*count).unwrap_or(usize::MAX);
                let inferred = Ty::Text {
                    max_bytes: src.min(MAX_TEXT_BYTES).min(limit.saturating_mul(4)),
                };
                return narrow_ty(&inferred, ty);
            }
            clamp_ty(ty)
        }
        Op::Unwrap { value } => {
            if let Some(slot) = regs.get(value)
                && let Ty::Option { inner } = &slot.ty
            {
                return narrow_ty(inner, ty);
            }
            clamp_ty(ty)
        }
        Op::Record { fields } => {
            if let Ty::Record { members } = ty
                && fields.keys().eq(members.keys())
            {
                let narrowed = fields
                    .iter()
                    .zip(members.values())
                    .map(|((name, id), member_ty)| {
                        let resolved = regs.get(id).map_or_else(
                            || clamp_ty(member_ty),
                            |slot| narrow_ty(&slot.ty, member_ty),
                        );
                        (name.clone(), resolved)
                    })
                    .collect();
                return Ty::Record { members: narrowed };
            }
            clamp_ty(ty)
        }
        Op::List { items } => effective_list_ty(items, ty, regs),
        Op::ListConcat { lhs, rhs } => effective_list_concat_ty(*lhs, *rhs, ty, regs),
        Op::Field { record, field } => {
            if let Some(slot) = regs.get(record)
                && let Ty::Record { members } = &slot.ty
                && let Some(member_ty) = members.get(field)
            {
                return narrow_ty(member_ty, ty);
            }
            clamp_ty(ty)
        }
        Op::Declassify { value, .. } | Op::Endorse { value, .. } => regs
            .get(value)
            .map_or_else(|| clamp_ty(ty), |slot| narrow_ty(&slot.ty, ty)),
        _ => clamp_ty(ty),
    }
}

fn eval_take(text: &str, limit: usize) -> Value {
    let end = text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(offset, _)| offset);
    Value::Text(text.get(..end).unwrap_or(text).to_owned())
}

// Conform elements before retaining them. Charge brackets and separators once,
// then each canonical payload. Even after overflow, later element traps must
// win over the aggregate size trap, as in ordinary conformance.
fn eval_list(ty: &Ty, items: &[u32], regs: &Registers) -> Result<Value> {
    let Ty::List { elem, .. } = ty else {
        return Err(Fault::Code("type"));
    };
    ty.check_list_len(items.len())?;
    let mut remaining = list_canonical_budget(items.len());
    let mut out = Vec::new();
    let mut checked = BTreeSet::new();
    for id in items {
        if remaining.is_none() && !checked.insert(*id) {
            continue;
        }
        let raw = &regs.get(id).ok_or(Fault::Code("unbound"))?.value;
        let item = elem.conform(raw.clone())?;
        remaining = charge_list_item(remaining, &item);
        if remaining.is_some() {
            out.push(item);
        }
    }
    remaining.ok_or(Fault::Code("list-too-long"))?;
    Ok(Value::List(out))
}

fn eval_list_concat(
    ty: &Ty,
    lhs: u32,
    rhs: u32,
    regs: &Registers,
    fuel: &mut u64,
) -> Result<Value> {
    let left_slot = regs.get(&lhs).ok_or(Fault::Code("unbound"))?;
    let right_slot = regs.get(&rhs).ok_or(Fault::Code("unbound"))?;
    validate_list_concat_types(&left_slot.ty, &right_slot.ty, ty)?;
    let Value::List(left) = &left_slot.value else {
        return Err(Fault::Code("type"));
    };
    let Value::List(right) = &right_slot.value else {
        return Err(Fault::Code("type"));
    };
    let copy_cost = type_weight(&left_slot.ty).saturating_add(type_weight(&right_slot.ty));
    charge_units(fuel, copy_cost)?;
    ty.concat_lists(left, right)
}

fn eval_scaled_binary(
    ty: &Ty,
    fun: ScaledOp,
    operands: (u32, u32),
    site: (u8, Rounding),
    regs: &Registers,
) -> Result<Value> {
    let (lhs, rhs) = operands;
    let (scale, rounding) = site;
    if scale > MAX_SCALED_SCALE {
        return Err(Fault::Code("type"));
    }
    let left_slot = regs.get(&lhs).ok_or(Fault::Code("unbound"))?;
    let right_slot = regs.get(&rhs).ok_or(Fault::Code("unbound"))?;
    validate_scaled_binary_types(fun, &left_slot.ty, &right_slot.ty, ty, scale)?;
    let left = left_slot.value.number()?;
    let right = right_slot.value.number()?;
    let dec = left.scaled_binary(right, fun, scale, rounding)?;
    Ok(Value::Dec(dec))
}

fn eval_intervals_overlap(regs: &Registers, ids: [u32; 4]) -> Result<Value> {
    let get = |id: u32| {
        regs.get(&id)
            .map(|slot| &slot.value)
            .ok_or(Fault::Code("unbound"))
    };
    let a_start = get(ids[0])?;
    let a_end = get(ids[1])?;
    let b_start = get(ids[2])?;
    let b_end = get(ids[3])?;
    let (a_start, a_end) = (a_start.instant()?, a_end.instant()?);
    let (b_start, b_end) = (b_start.instant()?, b_end.instant()?);
    if a_start >= a_end || b_start >= b_end {
        return Err(Fault::Code("invalid-interval"));
    }
    Ok(Value::Bool(a_start < b_end && b_start < a_end))
}

struct Machine<'a> {
    params: Vec<Value>,
    param_defs: &'a [Param],
    tables: &'a [Table],
    ctx: &'a Context<'a>,
}

impl Machine<'_> {
    fn block(
        &self,
        block: &Block,
        mut regs: Registers,
        fuel: &mut u64,
        depth: u8,
    ) -> Result<Value> {
        if depth >= 64 {
            return Err(Fault::Code("nesting"));
        }
        for binding in &block.lets {
            charge(fuel)?;
            let v = self.op(&binding.op, &binding.ty, &regs, fuel, depth + 1)?;
            let v = if matches!(binding.op, Op::List { .. } | Op::ListConcat { .. }) {
                v
            } else {
                let conformed = binding.ty.conform(v)?;
                if matches!(binding.op, Op::ScaledBinary { .. }) {
                    validate_scaled_output(&conformed)?;
                }
                conformed
            };
            let slot_ty = effective_slot_ty(&binding.op, &binding.ty, &regs, self.param_defs);
            if regs
                .insert(
                    binding.id,
                    Slot {
                        value: v,
                        ty: slot_ty,
                        dst_policy_text_const: is_dst_policy_text_const(&binding.op),
                    },
                )
                .is_some()
            {
                return Err(Fault::Code("duplicate-register"));
            }
        }
        regs.remove(&block.result)
            .map(|slot| slot.value)
            .ok_or(Fault::Code("unbound"))
    }

    fn op(&self, op: &Op, ty: &Ty, regs: &Registers, fuel: &mut u64, depth: u8) -> Result<Value> {
        let get_slot = |id: &u32| regs.get(id).ok_or(Fault::Code("unbound"));
        let get = |id: &u32| get_slot(id).map(|slot| &slot.value);
        match op {
            Op::Const { value } => ops::literal(value),
            Op::Param { param } => self.params.get(*param).cloned().ok_or(Fault::Code("param")),
            Op::Read { path } => match (self.ctx.read)(path)? {
                Some(raw) => ty.read(&raw),
                None if matches!(ty, Ty::Option { .. }) => Ok(Value::Option(None)),
                None => Err(Fault::Code("missing-read")),
            },
            Op::Exists { path } => Ok(Value::Bool((self.ctx.read)(path)?.is_some())),
            Op::Un { fun, arg } => {
                let slot = get_slot(arg)?;
                if fun == "trim" {
                    let max_bytes = text_max_bytes(&slot.ty)?;
                    let _ = slot.value.text()?;
                    charge_units(fuel, text_weight(max_bytes))?;
                }
                ops::unary(fun, &slot.value)
            }
            Op::Bin { fun, lhs, rhs } => ops::binary(fun, get(lhs)?, get(rhs)?),
            Op::Div {
                num,
                den,
                rounding,
                scale,
            } => {
                let d = get(num)?
                    .number()?
                    .div(get(den)?.number()?, *scale, *rounding)?;
                if matches!(ty, Ty::Int { .. }) && *scale == 0 {
                    Ok(Value::Int(
                        i64::try_from(d.mantissa).map_err(Fault::number("overflow"))?,
                    ))
                } else {
                    Ok(Value::Dec(d))
                }
            }
            Op::DateAddMonths { date, months, mode } => {
                let (Value::Date(d), Value::Int(n)) = (get(date)?, get(months)?) else {
                    return Err(Fault::Code("type"));
                };
                Ok(Value::Date(calendar::add_months(
                    *d,
                    *n,
                    matches!(mode, DateMode::Clamp),
                )?))
            }
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => eval_intervals_overlap(regs, [*a_start, *a_end, *b_start, *b_end]),
            Op::StartsWith { text, prefix } => {
                let (text, prefix) = (get_slot(text)?, get_slot(prefix)?);
                let (text_cap, prefix_cap) =
                    (text_max_bytes(&text.ty)?, text_max_bytes(&prefix.ty)?);
                let (text, prefix) = (text.value.text()?, prefix.value.text()?);
                charge_units(
                    fuel,
                    text_weight(text_cap).saturating_add(text_weight(prefix_cap)),
                )?;
                Ok(Value::Bool(text.starts_with(prefix)))
            }
            Op::Take { text, count } => {
                if *count > MAX_TAKE_SCALARS {
                    return Err(Fault::Code("type"));
                }
                let slot = get_slot(text)?;
                let src_cap = text_max_bytes(&slot.ty)?;
                let text = slot.value.text()?;
                let limit = usize::try_from(*count).map_err(Fault::number("type"))?;
                let out_cap = src_cap.min(limit.saturating_mul(4));
                charge_units(fuel, text_weight(out_cap))?;
                Ok(eval_take(text, limit))
            }
            Op::DaysBetween { from, to } => {
                let (from, to) = (get(from)?, get(to)?);
                Ok(Value::Int(calendar::days_between(from.date()?, to.date()?)))
            }
            Op::AddDays { date, days } => {
                let (date, days) = (get(date)?, get(days)?);
                Ok(Value::Date(calendar::add_days(date.date()?, days.int()?)?))
            }
            Op::AddSeconds { instant, seconds } => {
                let (instant, seconds) = (get(instant)?, get(seconds)?);
                Ok(Value::Instant(calendar::add_seconds(
                    instant.instant()?,
                    seconds.int()?,
                )?))
            }
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => {
                let (local, zone, policy) = (get_slot(local)?, get_slot(zone)?, get_slot(policy)?);
                let local_cap = text_max_bytes(&local.ty)?;
                let zone_cap = text_max_bytes(&zone.ty)?;
                let (policy, policy_weight) = dst_policy_slot(policy)?;
                let (local, zone) = (local.value.text()?, zone.value.text()?);
                let extra = TZ_RESOLVE_COST
                    .saturating_add(text_weight(local_cap))
                    .saturating_add(text_weight(zone_cap))
                    .saturating_add(policy_weight);
                charge_units(fuel, extra)?;
                Ok(Value::Instant(tzdb::resolve_local_timestamp(
                    local, zone, policy,
                )?))
            }
            Op::If {
                cond,
                then,
                otherwise,
            } => {
                let body = if get(cond)?.boolean()? {
                    then
                } else {
                    otherwise
                };
                self.block(body, regs.clone(), fuel, depth)
            }
            Op::Unwrap { value } => match get(value)? {
                Value::Option(Some(v)) => Ok(v.as_ref().clone()),
                Value::Option(None) => Err(Fault::Code("unwrap-none")),
                _ => Err(Fault::Code("type")),
            },
            Op::Record { fields } => {
                let mut out = BTreeMap::new();
                for (name, id) in fields {
                    out.insert(name.clone(), get(id)?.clone());
                }
                Ok(Value::Record(out))
            }
            Op::List { items } => eval_list(ty, items, regs),
            Op::ListConcat { lhs, rhs } => eval_list_concat(ty, *lhs, *rhs, regs, fuel),
            Op::ScaledBinary {
                fun,
                lhs,
                rhs,
                scale,
                rounding,
            } => eval_scaled_binary(ty, *fun, (*lhs, *rhs), (*scale, *rounding), regs),
            Op::Field { record, field } => {
                let Value::Record(r) = get(record)? else {
                    return Err(Fault::Code("type"));
                };
                r.get(field).cloned().ok_or(Fault::Code("field"))
            }
            Op::Declassify { value, rule } | Op::Endorse { value, rule } => {
                if rule.is_empty() {
                    return Err(Fault::Code("rule"));
                }
                Ok(get(value)?.clone())
            }
            Op::ReadSetting { key, as_of } => {
                let date = as_of
                    .as_ref()
                    .map(|id| match get(id)? {
                        Value::Date(d) => Ok(*d),
                        _ => Err(Fault::Code("type")),
                    })
                    .transpose()?;
                self.ctx.setting(key, date, ty)
            }
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => {
                let list_slot = get_slot(list)?;
                let (Value::List(items), Ty::List { elem: elem_ty, .. }) =
                    (&list_slot.value, &list_slot.ty)
                else {
                    return Err(Fault::Code("type"));
                };
                let mut result = ty.conform(get(init)?.clone())?;
                for item in items {
                    charge(fuel)?;
                    let mut scope = regs.clone();
                    scope.insert(
                        *acc,
                        Slot {
                            value: result,
                            ty: ty.clone(),
                            dst_policy_text_const: false,
                        },
                    );
                    scope.insert(
                        *elem,
                        Slot {
                            value: item.clone(),
                            ty: elem_ty.as_ref().clone(),
                            dst_policy_text_const: false,
                        },
                    );
                    result = ty.conform(self.block(step, scope, fuel, depth)?)?;
                }
                Ok(result)
            }
            Op::Match { table, scrutinees } => {
                let table = self.tables.get(*table).ok_or(Fault::Code("table"))?;
                if table.columns.len() != scrutinees.len() {
                    return Err(Fault::Code("table-width"));
                }
                let values = scrutinees
                    .iter()
                    .zip(&table.columns)
                    .map(|(id, t)| t.conform(get(id)?.clone()))
                    .collect::<Result<Vec<_>>>()?;
                self.select(table, &values, regs, fuel, depth)
            }
        }
    }

    fn select(
        &self,
        table: &Table,
        values: &[Value],
        regs: &Registers,
        fuel: &mut u64,
        depth: u8,
    ) -> Result<Value> {
        let mut hits = Vec::new();
        for arm in &table.arms {
            charge(fuel)?;
            if arm.pats.len() != values.len() {
                return Err(Fault::Code("table-width"));
            }
            let mut hit = true;
            for (p, v) in arm.pats.iter().zip(values) {
                hit &= ops::matches(p, v)?;
            }
            if !hit {
                continue;
            }
            if let Some(g) = &arm.guard
                && !self.block(g, regs.clone(), fuel, depth)?.boolean()?
            {
                continue;
            }
            if matches!(table.policy, Policy::Unique) && !hits.is_empty() {
                return Err(Fault::Code("match-overlap"));
            }
            let v = self.block(&arm.body, regs.clone(), fuel, depth)?;
            match table.policy {
                Policy::First => return Ok(v),
                Policy::Unique | Policy::Collect => hits.push(v),
            }
        }
        match table.policy {
            Policy::Collect => Ok(Value::List(hits)),
            Policy::First | Policy::Unique => hits.pop().ok_or(Fault::Code("out-of-range")),
        }
    }
}
