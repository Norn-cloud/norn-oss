use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Dec, EvalExit, TurnFuel, ValidatedInputs, Value as Cell, eval_with_budget};
use norn_ir::v2::core::{Op, ReadPath};
use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use crate::v2_ext::{ProgramFacts, at, decode, each_op, env};

pub(super) type Row = BTreeMap<String, Cell>;
pub(super) type Shape = BTreeMap<String, CoreType>;
pub(super) type Result<T> = std::result::Result<T, String>;
pub(super) const ROW_LIMIT: usize = 256;
const VALUE_LIMIT: usize = 16;
const FIELD_LIMIT: usize = 8;
const FUEL_ERROR: &str = "the project exhausted its finite analysis budget";

fn values(ty: &CoreType) -> Option<Vec<Cell>> {
    if let CoreType::Int(range) = ty {
        if range.hi.abs_diff(range.lo) >= u64::try_from(VALUE_LIMIT).ok()? {
            return None;
        }
        return Some((range.lo..=range.hi).map(Cell::Int).collect());
    }
    if let CoreType::Decimal(range) = ty {
        let lo = Dec::parse(&range.lo.0)?;
        let hi = Dec::parse(&range.hi.0)?;
        if lo.scale() != range.scale
            || hi.scale() != range.scale
            || lo.mantissa().abs_diff(hi.mantissa()) >= u128::try_from(VALUE_LIMIT).ok()?
        {
            return None;
        }
        return (lo.mantissa()..=hi.mantissa())
            .map(|n| Dec::new(n, range.scale).map(Cell::Dec))
            .collect();
    }
    if let CoreType::Enum { values } = ty
        && values.len() <= VALUE_LIMIT
        && values.iter().all(|value| value.len() <= 128)
    {
        return Some(values.iter().cloned().map(Cell::Text).collect());
    }
    (*ty == CoreType::Bool).then(|| vec![Cell::Bool(false), Cell::Bool(true)])
}

pub(super) fn rows(shape: &Shape) -> Result<Vec<Row>> {
    if shape.len() > FIELD_LIMIT {
        return Err(format!("more than {FIELD_LIMIT} fields in a row or input"));
    }
    let mut rows = vec![Row::new()];
    for (name, ty) in shape {
        let options = values(ty).filter(|options| !options.is_empty())
            .ok_or_else(|| format!("{name} needs a nonempty finite boolean, enum, integer or exact decimal domain within {VALUE_LIMIT} values"))?;
        if rows.len().saturating_mul(options.len()) > ROW_LIMIT {
            return Err(format!(
                "{name} exceeds the {ROW_LIMIT} combinations per row or input"
            ));
        }
        let mut next = Vec::new();
        for row in rows {
            for option in &options {
                let mut copy = row.clone();
                copy.insert(name.clone(), option.clone());
                next.push(copy);
            }
        }
        rows = next;
    }
    Ok(rows)
}

pub(super) fn display(row: &Row) -> Value {
    Value::Object(
        row.iter()
            .map(|(key, value)| {
                let encoded = if let Cell::Bool(x) = value {
                    json!(x)
                } else if let Cell::Int(x) = value {
                    json!(x)
                } else if let Cell::Dec(x) = value {
                    json!(x.to_string())
                } else if let Cell::Text(x) = value {
                    json!(x)
                } else {
                    Value::Null
                };
                (key.clone(), encoded)
            })
            .collect(),
    )
}

pub(super) struct Program {
    facts: ProgramFacts,
    reads: BTreeSet<ReadPath>,
}

impl Program {
    pub(super) fn load(value: &Value, alias: &str, object: &str, inputs: &Shape) -> Result<Self> {
        let rule = decode(value)?;
        if !rule
            .params
            .iter()
            .all(|(key, ty)| inputs.get(key) == Some(ty))
            || rule.slice.len() > 1
            || rule.slice.iter().any(|entry| {
                entry.name != alias
                    || entry.object_type.0 != object
                    || at(value, "/slice/0/key").as_str() != Some("triggerObject")
            })
        {
            return Err(format!(
                "{} needs a direct row and named inputs",
                rule.rule_id
            ));
        }
        let mut reads = BTreeSet::new();
        let mut unsupported = false;
        each_op(&rule.program, &mut |op| {
            if let Op::Read { path } = op {
                unsupported |= !path.hops.is_empty() || path.alias != alias;
                reads.insert(path.clone());
            }
            unsupported |= matches!(
                op,
                Op::Exists { .. }
                    | Op::ReadSetting { .. }
                    | Op::Tally { .. }
                    | Op::Endorse { .. }
                    | Op::Declassify { .. }
            );
        });
        if unsupported {
            return Err(format!(
                "{} reads outside a plain row or uses a trust boundary",
                rule.rule_id
            ));
        }
        let facts =
            ProgramFacts::admit_rule(&rule, &env(&rule.slice)).map_err(|why| why.to_string())?;
        if facts.escapes_output() {
            return Err(format!("{} may exceed its output type", rule.rule_id));
        }
        Ok(Self { facts, reads })
    }

    pub(super) fn persisted(&self, values: &serde_json::Map<String, Value>) -> Result<Row> {
        let mut row = Row::new();
        let mut error = None;
        crate::v2_ext::law_flow::each_let(self.facts.admitted().program(), &mut |binding| {
            if let Op::Read { path } = &binding.op {
                let key = path.property.as_str();
                let cell = values
                    .get(key)
                    .and_then(|value| norn_ir::RuntimeValue::from_json_text(value.to_string()).ok())
                    .and_then(|value| norn_core::persisted::core(&binding.ty, &value));
                if let Some(value) = cell {
                    row.insert(key.to_owned(), value);
                } else {
                    error = Some(format!(
                        "cannot resolve the installed ontology law input {key}"
                    ));
                }
            }
        });
        error.map_or(Ok(row), Err)
    }

    pub(super) fn eval(&self, before: &Row, input: &Row, fuel: &mut TurnFuel) -> Result<Cell> {
        let core = self.facts.admitted();
        let params = core
            .program()
            .params
            .iter()
            .map(|param| {
                input
                    .get(&param.name)
                    .cloned()
                    .ok_or_else(|| format!("missing input {}", param.name))
            })
            .collect::<Result<_>>()?;
        let mut reads = BTreeMap::new();
        for path in &self.reads {
            let cell = before
                .get(&path.property.0)
                .ok_or_else(|| format!("missing field {}", path.property.0))?;
            let value = match cell {
                Cell::None => continue,
                Cell::Some(value) => value.as_ref(),
                Cell::Bool(_)
                | Cell::Int(_)
                | Cell::Dec(_)
                | Cell::Text(_)
                | Cell::Date(_)
                | Cell::Instant(_)
                | Cell::Duration(_)
                | Cell::List(_)
                | Cell::Record(_)
                | Cell::Json(_) => cell,
            };
            reads.insert(path.clone(), value.clone());
        }
        let args = ValidatedInputs::new(core, params, reads).map_err(|why| why.to_string())?;
        let report = eval_with_budget(core, &args, core.budget().min(fuel.remaining()))
            .map_err(|why| why.to_string())?;
        fuel.charge(report.fuel_used.max(1))
            .map_err(|_err| FUEL_ERROR.to_owned())?;
        match report.exit {
            EvalExit::Value(cell) => Ok(cell),
            EvalExit::Trap(_) => Err("a Core evaluation traps on a declared case".to_owned()),
            EvalExit::OutOfFuel => Err(FUEL_ERROR.to_owned()),
        }
    }

    pub(super) fn test(&self, before: &Row, input: &Row, fuel: &mut TurnFuel) -> Result<bool> {
        if let Cell::Bool(value) = self.eval(before, input, fuel)? {
            return Ok(value);
        }
        Err("expected a boolean Core predicate".to_owned())
    }
}
