mod bounds;
mod tally;
mod validate;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

use self::bounds::{effective_slot_ty, type_weight};
use self::validate::{validate_persisted_enums, validate_program, validate_scaled_output};
use crate::ir::{Block, DateMode, Op, Param, Path, Policy, Program, Setting, Table};
use crate::value::{
    MAX_TEXT_BYTES, Ty, Value, charge_list_item, list_canonical_budget, text_weight,
};
use crate::{Fault, Result, calendar, decode, ensure, ops, tzdb};

const TZ_RESOLVE_COST: u64 = 16;

#[derive(Clone)]
struct Slot {
    value: Value,
    ty: Ty,
}

type Registers = BTreeMap<u32, Slot>;
type Reader<'a> = dyn Fn(&Path) -> Result<Option<Json>> + 'a;

pub(crate) struct Context<'a> {
    pub input: &'a Json,
    pub read: &'a Reader<'a>,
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
            ensure(end.is_none_or(|e| e > start), "setting-overlap")?;
            intervals.push((start, end.unwrap_or(i32::MAX), entry));
        }
        intervals.sort_by_key(|i| i.0);
        ensure(
            !intervals.windows(2).any(|w| w[0].1 > w[1].0),
            "setting-overlap",
        )?;
        let target = date.or(self.today).ok_or(Fault::Code("date"))?;
        if let Some((_, _, e)) = intervals
            .iter()
            .find(|(from, to, _)| (*from..*to).contains(&target))
        {
            return e.ty.read(&e.value);
        }
        ensure(matches!(ty, Ty::Option { .. }), "setting-missing")?;
        Ok(Value::Option(None))
    }
}

pub(crate) fn rule(raw: &Json, ctx: &Context<'_>, fuel: &mut u64) -> Result<Value> {
    let (core, output) = if raw.get("ruleVersion").is_some() {
        ensure(raw["ruleVersion"] == "3", "rule-version")?;
        ensure(raw.get("body").is_none(), "rule-body")?;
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
        ensure(
            declared.iter().map(|(n, ty)| (n.as_str(), ty)).eq(slots
                .iter()
                .map(|p| (p["name"].as_str().unwrap_or_default(), &p["ty"]))),
            "rule-params",
        )?;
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
    let v = machine.block(&program.body, &mut Registers::new(), fuel, 0)?;
    if let Some(ty) = output {
        ty.conform(v)
    } else {
        Ok(v)
    }
}

fn slot(regs: &Registers, id: u32) -> Result<&Slot> {
    regs.get(&id).ok_or(Fault::Code("unbound"))
}

fn val(regs: &Registers, id: u32) -> Result<&Value> {
    slot(regs, id).map(|s| &s.value)
}

fn charge_units(fuel: &mut u64, units: u64) -> Result<()> {
    *fuel = fuel.checked_sub(units).ok_or(Fault::Code("out-of-fuel"))?;
    Ok(())
}

fn text_slot(s: &Slot) -> Result<(&str, usize)> {
    let Ty::Text { max_bytes } = s.ty else {
        return Err(Fault::Code("type"));
    };
    Ok((s.value.text()?, max_bytes.min(MAX_TEXT_BYTES)))
}

fn eval_list(ty: &Ty, items: &[u32], regs: &Registers) -> Result<Value> {
    let Ty::List { elem, .. } = ty else {
        return Err(Fault::Code("type"));
    };
    ty.check_list_len(items.len())?;
    let (mut remaining, mut out, mut checked) = (
        list_canonical_budget(items.len()),
        Vec::new(),
        BTreeSet::new(),
    );
    for id in items {
        if remaining.is_none() && !checked.insert(*id) {
            continue;
        }
        let item = elem.conform(regs.get(id).ok_or(Fault::Code("unbound"))?.value.clone())?;
        remaining = charge_list_item(remaining, &item);
        if remaining.is_some() {
            out.push(item);
        }
    }
    remaining.ok_or(Fault::Code("list-too-long"))?;
    Ok(Value::List(out))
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
        regs: &mut Registers,
        fuel: &mut u64,
        depth: u8,
    ) -> Result<Value> {
        ensure(depth < 64, "nesting")?;
        let mut added = Vec::with_capacity(block.lets.len());
        for b in &block.lets {
            charge_units(fuel, 1)?;
            let v = self.op(&b.op, &b.ty, regs, fuel, depth + 1)?;
            let v = if matches!(b.op, Op::List { .. } | Op::ListConcat { .. }) {
                v
            } else {
                let conformed = b.ty.conform(v)?;
                if matches!(b.op, Op::ScaledBinary { .. }) {
                    validate_scaled_output(&conformed)?;
                }
                conformed
            };
            let ty = effective_slot_ty(&b.op, &b.ty, regs, self.param_defs);
            ensure(
                regs.insert(b.id, Slot { value: v, ty }).is_none(),
                "duplicate-register",
            )?;
            added.push(b.id);
        }
        let mut res = None;
        for id in added {
            let slot = regs.remove(&id);
            if id == block.result {
                res = slot.map(|s| s.value);
            }
        }
        res.or_else(|| regs.get(&block.result).map(|s| s.value.clone()))
            .ok_or(Fault::Code("unbound"))
    }

    fn op(
        &self,
        op: &Op,
        ty: &Ty,
        regs: &mut Registers,
        fuel: &mut u64,
        depth: u8,
    ) -> Result<Value> {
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
                let s = slot(regs, *arg)?;
                if fun == "trim" {
                    let (_, cap) = text_slot(s)?;
                    charge_units(fuel, text_weight(cap))?;
                }
                ops::unary(fun, &s.value)
            }
            Op::Bin { fun, lhs, rhs } => match fun.as_str() {
                "try-mul" => {
                    let (Value::Dec(a), Value::Dec(b)) = (val(regs, *lhs)?, val(regs, *rhs)?)
                    else {
                        return Err(Fault::Code("type"));
                    };
                    Ok(Value::Option(
                        a.try_mul(*b)?.map(|d| Box::new(Value::Dec(d))),
                    ))
                }
                "nearest-quotients" => {
                    let (Value::Dec(a), Value::Dec(b)) = (val(regs, *lhs)?, val(regs, *rhs)?)
                    else {
                        return Err(Fault::Code("type"));
                    };
                    charge_units(fuel, u64::from(a.scale))?;
                    Ok(Value::List(
                        a.nearest_quotients(*b)?
                            .into_iter()
                            .map(Value::Dec)
                            .collect(),
                    ))
                }
                _ => ops::binary(fun, val(regs, *lhs)?, val(regs, *rhs)?),
            },
            Op::Div {
                num,
                den,
                rounding,
                scale,
            } => {
                let d = val(regs, *num)?.number()?.div(
                    val(regs, *den)?.number()?,
                    *scale,
                    *rounding,
                )?;
                if matches!(ty, Ty::Int { .. }) && *scale == 0 {
                    Ok(Value::Int(
                        i64::try_from(d.mantissa).map_err(Fault::number("overflow"))?,
                    ))
                } else {
                    Ok(Value::Dec(d))
                }
            }
            Op::DateAddMonths { date, months, mode } => Ok(Value::Date(calendar::add_months(
                val(regs, *date)?.date()?,
                val(regs, *months)?.int()?,
                matches!(mode, DateMode::Clamp),
            )?)),
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => {
                let (as_, ae) = (
                    val(regs, *a_start)?.instant()?,
                    val(regs, *a_end)?.instant()?,
                );
                let (bs, be) = (
                    val(regs, *b_start)?.instant()?,
                    val(regs, *b_end)?.instant()?,
                );
                ensure(as_ < ae && bs < be, "invalid-interval")?;
                Ok(Value::Bool(as_ < be && bs < ae))
            }
            Op::StartsWith { text, prefix } => {
                let ((ts, tc), (ps, pc)) = (
                    text_slot(slot(regs, *text)?)?,
                    text_slot(slot(regs, *prefix)?)?,
                );
                charge_units(fuel, text_weight(tc).saturating_add(text_weight(pc)))?;
                Ok(Value::Bool(ts.starts_with(ps)))
            }
            Op::Take { text, count } => {
                let (text, cap) = text_slot(slot(regs, *text)?)?;
                let limit = *count as usize;
                charge_units(fuel, text_weight(cap.min(limit.saturating_mul(4))))?;
                let end = text
                    .char_indices()
                    .nth(limit)
                    .map_or(text.len(), |(o, _)| o);
                Ok(Value::Text(text.get(..end).unwrap_or(text).to_owned()))
            }
            Op::Tokens {
                text,
                max_count,
                max_bytes,
            } => {
                let s = slot(regs, *text)?;
                let (text, _) = text_slot(s)?;
                charge_units(fuel, type_weight(&s.ty))?;
                let (count, bytes) = (*max_count as usize, *max_bytes as usize);
                if bytes == 0 {
                    return Ok(Value::List(Vec::new()));
                }
                Ok(Value::List(
                    text.split(|c: char| !c.is_ascii_alphanumeric())
                        .filter(|run| !run.is_empty())
                        .take(count)
                        .map(|run| Value::Text(run.get(..bytes).unwrap_or(run).to_owned()))
                        .collect(),
                ))
            }
            Op::DaysBetween { from, to } => Ok(Value::Int(calendar::days_between(
                val(regs, *from)?.date()?,
                val(regs, *to)?.date()?,
            ))),
            Op::SecondsBetween { from, to } => Ok(Value::Dec(calendar::seconds_between(
                val(regs, *from)?.instant()?,
                val(regs, *to)?.instant()?,
            )?)),
            Op::AddDays { date, days } => Ok(Value::Date(calendar::add_days(
                val(regs, *date)?.date()?,
                val(regs, *days)?.int()?,
            )?)),
            Op::AddSeconds { instant, seconds } => Ok(Value::Instant(calendar::add_seconds(
                val(regs, *instant)?.instant()?,
                val(regs, *seconds)?.int()?,
            )?)),
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => {
                let (ls, lc) = text_slot(slot(regs, *local)?)?;
                let (zs, zc) = text_slot(slot(regs, *zone)?)?;
                let pol = match val(regs, *policy)? {
                    Value::Text(s) | Value::Enum(s) => s.as_str(),
                    _ => return Err(Fault::Code("type")),
                };
                let extra = TZ_RESOLVE_COST
                    .saturating_add(text_weight(lc))
                    .saturating_add(text_weight(zc))
                    .saturating_add(1);
                charge_units(fuel, extra)?;
                Ok(Value::Instant(tzdb::resolve_local_timestamp(ls, zs, pol)?))
            }
            Op::If {
                cond,
                then,
                otherwise,
            } => {
                let body = if val(regs, *cond)?.boolean()? {
                    then
                } else {
                    otherwise
                };
                self.block(body, regs, fuel, depth)
            }
            Op::Unwrap { value } => match val(regs, *value)? {
                Value::Option(Some(v)) => Ok(v.as_ref().clone()),
                Value::Option(None) => Err(Fault::Code("unwrap-none")),
                _ => Err(Fault::Code("type")),
            },
            Op::Record { fields } => Ok(Value::Record(
                fields
                    .iter()
                    .map(|(k, id)| Ok((k.clone(), val(regs, *id)?.clone())))
                    .collect::<Result<_>>()?,
            )),
            Op::List { items } => eval_list(ty, items, regs),
            Op::ListConcat { lhs, rhs } => {
                let (l, r) = (slot(regs, *lhs)?, slot(regs, *rhs)?);
                let (Value::List(lv), Value::List(rv)) = (&l.value, &r.value) else {
                    return Err(Fault::Code("type"));
                };
                charge_units(fuel, type_weight(&l.ty).saturating_add(type_weight(&r.ty)))?;
                ty.concat_lists(lv, rv)
            }
            Op::ScaledBinary {
                fun,
                lhs,
                rhs,
                scale,
                rounding,
            } => Ok(Value::Dec(val(regs, *lhs)?.number()?.scaled_binary(
                val(regs, *rhs)?.number()?,
                *fun,
                *scale,
                *rounding,
            )?)),
            Op::Field { record, field } => match val(regs, *record)? {
                Value::Record(r) => r.get(field).cloned().ok_or(Fault::Code("field")),
                _ => Err(Fault::Code("type")),
            },
            Op::Declassify { value, rule } | Op::Endorse { value, rule } => {
                ensure(!rule.is_empty(), "rule")?;
                Ok(val(regs, *value)?.clone())
            }
            Op::ReadSetting { key, as_of } => {
                let date = as_of.map(|id| val(regs, id)?.date()).transpose()?;
                self.ctx.setting(key, date, ty)
            }
            Op::Tally {
                list,
                filter,
                measure,
            } => tally::eval(*list, filter.as_ref(), measure, ty, regs, fuel),
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => {
                let ls = slot(regs, *list)?;
                let (Value::List(items), Ty::List { elem: elem_ty, .. }) = (&ls.value, &ls.ty)
                else {
                    return Err(Fault::Code("type"));
                };
                let mut result = ty.conform(val(regs, *init)?.clone())?;
                if items.is_empty() {
                    return Ok(result);
                }
                let (items, elem_ty) = (items.clone(), elem_ty.as_ref().clone());
                let (saved_acc, saved_elem) = (regs.remove(acc), regs.remove(elem));
                for item in items {
                    charge_units(fuel, 1)?;
                    regs.insert(
                        *acc,
                        Slot {
                            value: result,
                            ty: ty.clone(),
                        },
                    );
                    regs.insert(
                        *elem,
                        Slot {
                            value: item,
                            ty: elem_ty.clone(),
                        },
                    );
                    result = ty.conform(self.block(step, regs, fuel, depth)?)?;
                }
                regs.remove(elem);
                regs.remove(acc);
                if let Some(s) = saved_acc {
                    regs.insert(*acc, s);
                }
                if let Some(s) = saved_elem {
                    regs.insert(*elem, s);
                }
                Ok(result)
            }
            Op::Match { table, scrutinees } => {
                let table = self.tables.get(*table).ok_or(Fault::Code("table"))?;
                ensure(table.columns.len() == scrutinees.len(), "table-width")?;
                let values = scrutinees
                    .iter()
                    .zip(&table.columns)
                    .map(|(id, t)| t.conform(val(regs, *id)?.clone()))
                    .collect::<Result<Vec<_>>>()?;
                self.select(table, &values, regs, fuel, depth)
            }
        }
    }

    fn select(
        &self,
        table: &Table,
        values: &[Value],
        regs: &mut Registers,
        fuel: &mut u64,
        depth: u8,
    ) -> Result<Value> {
        let mut hits = Vec::new();
        for arm in &table.arms {
            charge_units(fuel, 1)?;
            ensure(arm.pats.len() == values.len(), "table-width")?;
            let mut hit = true;
            for (p, v) in arm.pats.iter().zip(values) {
                hit &= ops::matches(p, v)?;
            }
            if !hit {
                continue;
            }
            if let Some(g) = &arm.guard
                && !self.block(g, regs, fuel, depth)?.boolean()?
            {
                continue;
            }
            ensure(
                !(matches!(table.policy, Policy::Unique) && !hits.is_empty()),
                "match-overlap",
            )?;
            let v = self.block(&arm.body, regs, fuel, depth)?;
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
