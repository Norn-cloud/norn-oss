use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

use crate::ir::{Block, DateMode, Op, Path, Policy, Program, Setting, Table};
use crate::value::{Ty, Value, charge_list_item, list_canonical_budget};
use crate::{Fault, Result, calendar, decode, ops};

type Registers = BTreeMap<u32, Value>;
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
    let machine = Machine {
        params,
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

fn charge(fuel: &mut u64) -> Result<()> {
    *fuel = fuel.checked_sub(1).ok_or(Fault::Code("out-of-fuel"))?;
    Ok(())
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
        let raw = regs.get(id).ok_or(Fault::Code("unbound"))?;
        let item = elem.conform(raw.clone())?;
        remaining = charge_list_item(remaining, &item);
        if remaining.is_some() {
            out.push(item);
        }
    }
    remaining.ok_or(Fault::Code("list-too-long"))?;
    Ok(Value::List(out))
}

fn eval_intervals_overlap(regs: &Registers, ids: [u32; 4]) -> Result<Value> {
    let get = |id: u32| regs.get(&id).ok_or(Fault::Code("unbound"));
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
            let v = if matches!(binding.op, Op::List { .. }) {
                v
            } else {
                binding.ty.conform(v)?
            };
            if regs.insert(binding.id, v).is_some() {
                return Err(Fault::Code("duplicate-register"));
            }
        }
        regs.remove(&block.result).ok_or(Fault::Code("unbound"))
    }

    fn op(&self, op: &Op, ty: &Ty, regs: &Registers, fuel: &mut u64, depth: u8) -> Result<Value> {
        let get = |id: &u32| regs.get(id).ok_or(Fault::Code("unbound"));
        match op {
            Op::Const { value } => ops::literal(value),
            Op::Param { param } => self.params.get(*param).cloned().ok_or(Fault::Code("param")),
            Op::Read { path } => match (self.ctx.read)(path)? {
                Some(raw) => ty.read(&raw),
                None if matches!(ty, Ty::Option { .. }) => Ok(Value::Option(None)),
                None => Err(Fault::Code("missing-read")),
            },
            Op::Exists { path } => Ok(Value::Bool((self.ctx.read)(path)?.is_some())),
            Op::Un { fun, arg } => ops::unary(fun, get(arg)?),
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
                let Value::List(items) = get(list)? else {
                    return Err(Fault::Code("type"));
                };
                let mut result = ty.conform(get(init)?.clone())?;
                for item in items {
                    charge(fuel)?;
                    let mut scope = regs.clone();
                    scope.insert(*acc, result);
                    scope.insert(*elem, item.clone());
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
