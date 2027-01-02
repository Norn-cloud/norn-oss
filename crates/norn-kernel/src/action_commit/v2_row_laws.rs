use std::collections::BTreeMap;

use norn_checker::ifc::v2::admission::ProgramFacts;
use norn_checker::v2_ext::law_flow;
use norn_core::{Abs, CoreEnv, Date, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, RuntimeValue, SliceKey};

use super::v2_exec::V2Policy;
use super::v2_exec::effects::{settings, today, today_in};
use super::v2_exec::values::present;
use norn_core::persisted::core;

use norn_core::fuel::V2_RULE_FUEL as FUEL_BUDGET;

pub type RowRead<'r> = dyn FnMut(&ReadPath) -> Result<Option<RuntimeValue>, String> + 'r;

pub struct RowSettings<'p> {
    pub policy: &'p V2Policy,
    pub today: Date,
}

impl<'p> RowSettings<'p> {
    #[must_use]
    pub fn at(policy: &'p V2Policy, millis: u64) -> Option<Self> {
        let today = today::<()>(millis).ok()?;
        Some(Self { policy, today })
    }

    #[must_use]
    pub fn for_type(
        policy: &'p V2Policy,
        object_type: &ObjectTypeName,
        millis: u64,
    ) -> Option<Self> {
        let tz = policy.timezones.get(object_type).map(String::as_str);
        let today = today_in::<()>(millis, tz).ok()?;
        Some(Self { policy, today })
    }
}

#[must_use]
pub fn reads_settings(laws: &[RulePayloadV3]) -> bool {
    laws.iter()
        .any(|law| block_reads_settings(&law.program.body, &law.program))
}

#[must_use]
pub fn needs_only_the_record(law: &RulePayloadV3) -> bool {
    !block_reads_settings(&law.program.body, &law.program)
        && law
            .program
            .read_paths()
            .iter()
            .all(|path| path.hops.is_empty())
}

#[must_use]
pub fn actions_decide_every_write(law: &RulePayloadV3) -> bool {
    law.slice
        .iter()
        .find(|entry| matches!(entry.key, SliceKey::TriggerObject))
        .is_none_or(|trigger| !law_flow::reads_only_its_fields(&law.program, &trigger.name))
}

pub(crate) fn block_reads_settings(block: &Block, program: &CoreProgram) -> bool {
    block.lets.iter().any(|binding| match &binding.op {
        Op::ReadSetting { .. } => true,
        Op::If {
            then, otherwise, ..
        } => block_reads_settings(then, program) || block_reads_settings(otherwise, program),
        Op::Fold { step, .. } | Op::AgreeBy { step, .. } => block_reads_settings(step, program),
        Op::Match { table, .. } => program
            .tables
            .get(*table)
            .into_iter()
            .flat_map(|t| t.arms.iter())
            .any(|arm| {
                arm.guard
                    .as_ref()
                    .is_some_and(|guard| block_reads_settings(guard, program))
                    || block_reads_settings(&arm.body, program)
            }),
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::ScaledBinary { .. }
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
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::ListConcat { .. }
        | Op::Tally { .. }
        | Op::ListQuery { .. }
        | Op::Field { .. } => false,
    })
}

pub fn evaluate_row_law(
    law: &RulePayloadV3,
    read: &mut RowRead<'_>,
    settings: &RowSettings<'_>,
) -> Option<Result<bool, String>> {
    let alias = law
        .slice
        .iter()
        .find(|entry| matches!(entry.key, SliceKey::TriggerObject))?
        .name
        .clone();
    Some(evaluate(law, &alias, read, settings))
}

pub(crate) fn evaluate_invariant_row(
    law: &RulePayloadV3,
    values: &norn_ir::RuntimeObject,
) -> Result<bool, String> {
    let alias = law
        .slice
        .first()
        .map_or("self", |entry| entry.name.as_str());
    let policy = V2Policy::default();
    let settings = RowSettings {
        policy: &policy,
        today: today::<()>(0).map_err(|_err| "epoch date unavailable".to_owned())?,
    };
    let mut read = |path: &ReadPath| -> Result<Option<RuntimeValue>, String> {
        if !path.hops.is_empty() {
            return Err("link not read".to_owned());
        }
        Ok(values.get(path.property.as_str()).cloned())
    };
    evaluate(law, alias, &mut read, &settings)
}

fn evaluate(
    law: &RulePayloadV3,
    alias: &str,
    read: &mut RowRead<'_>,
    at: &RowSettings<'_>,
) -> Result<bool, String> {
    let id = &law.rule_id;
    let program = &law.program;
    let mut paths = BTreeMap::new();
    footprint(&program.body, program, &mut paths);
    let env = CoreEnv {
        aliases: BTreeMap::from([(alias.to_owned(), ReadSource::Snapshot)]),
        budget: FUEL_BUDGET,
    };
    let facts = ProgramFacts::admit_rule(law, &env).map_err(|e| format!("{id}: {e}"))?;
    let admitted = facts.admitted();
    if !admitted.program().params.is_empty() {
        return Err(format!("{id} takes parameters a stored row cannot supply"));
    }
    let mut reads = BTreeMap::new();
    for (path, ty) in paths {
        if path.alias != alias {
            continue;
        }
        let Some(raw) = read(&path)?.filter(|raw| *raw != RuntimeValue::Null) else {
            continue;
        };
        let value = match &ty {
            Some(ty) => core(present(ty), &raw)
                .ok_or_else(|| format!("{id} reads {} outside its type", path.property.0))?,
            None => Value::Bool(true),
        };
        reads.insert(path, value);
    }
    let settings = settings(at.policy, admitted, at.today)
        .ok_or_else(|| format!("{id} reads a setting outside its type"))?;
    let validated = ValidatedInputs::new(admitted, Vec::new(), reads)
        .and_then(|validated| validated.with_settings(admitted, settings))
        .map_err(|e| format!("{id} cannot read the row: {e:?}"))?;
    let report = eval(admitted, &validated).map_err(|e| format!("{id}: {e:?}"))?;
    match report.exit {
        EvalExit::Value(Value::Bool(holds))
            if Abs::of(&law.output).is_ok_and(|abs| abs.contains(&Value::Bool(holds))) =>
        {
            Ok(holds)
        }
        EvalExit::Value(_) => Err(format!("{id} left its output type")),
        EvalExit::Trap(_) => Err(format!("{id} trapped")),
        EvalExit::OutOfFuel => Err(format!("{id} ran out of fuel")),
    }
}

fn footprint(
    block: &Block,
    program: &CoreProgram,
    paths: &mut BTreeMap<ReadPath, Option<CoreType>>,
) {
    for binding in &block.lets {
        match &binding.op {
            Op::Read { path } => {
                paths.insert(path.clone(), Some(binding.ty.clone()));
            }
            Op::Exists { path } => {
                paths.entry(path.clone()).or_insert(None);
            }
            Op::If {
                then, otherwise, ..
            } => {
                footprint(then, program, paths);
                footprint(otherwise, program, paths);
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => footprint(step, program, paths),
            Op::Match { table, .. } => {
                for arm in program
                    .tables
                    .get(*table)
                    .into_iter()
                    .flat_map(|t| t.arms.iter())
                {
                    if let Some(guard) = &arm.guard {
                        footprint(guard, program, paths);
                    }
                    footprint(&arm.body, program, paths);
                }
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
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
            | Op::ReadSetting { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tally { .. }
            | Op::ListQuery { .. }
            | Op::Field { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RowSettings, V2Policy, evaluate_invariant_row, evaluate_row_law, today};
    use norn_ir::v2::core::RulePayloadV3;
    use norn_ir::{RuntimeObject, RuntimeValue};
    use serde_json::json;

    #[test]
    fn invariant_row_refuses_unread_optional_link_while_row_law_distinguishes_set_and_unset() {
        let law: RulePayloadV3 = serde_json::from_value(json!({
            "ruleId": "demo.row.limit_bound",
            "ruleVersion": "3",
            "params": {},
            "output": {"kind": "bool"},
            "slice": [{"name": "self", "objectType": "demo.Row", "key": "triggerObject"}],
            "program": {
                "params": [],
                "body": {
                    "lets": [
                        {"id": 0, "ty": {"kind": "int", "lo": 0, "hi": 10000}, "op": {"kind": "read", "path": {"alias": "self", "property": "amount"}}},
                        {"id": 1, "ty": {"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 10000}}, "op": {"kind": "read", "path": {"alias": "self", "hops": ["parent"], "property": "limit"}}},
                        {"id": 2, "ty": {"kind": "int", "lo": 0, "hi": 10000}, "op": {"kind": "const", "value": {"kind": "int", "value": 1000}}},
                        {"id": 3, "ty": {"kind": "int", "lo": 0, "hi": 10000}, "op": {"kind": "unwrap", "value": 1, "fallback": 2}},
                        {"id": 4, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "le", "lhs": 0, "rhs": 3}}
                    ],
                    "result": 4
                }
            }
        }))
        .unwrap();

        let mut row = RuntimeObject::new();
        row.insert("amount".to_owned(), RuntimeValue::from(500_i64));
        let policy = V2Policy::default();
        let settings = RowSettings {
            policy: &policy,
            today: today::<()>(0).unwrap(),
        };

        norn_testkit::finite::check_property([0_u8, 1, 2], |case| match case {
            0 => {
                let mut read = |path: &norn_ir::v2::core::ReadPath| {
                    if path.hops.is_empty() {
                        Ok(row.get(path.property.as_str()).cloned())
                    } else {
                        Ok(Some(RuntimeValue::from(100_i64)))
                    }
                };
                assert_eq!(
                    evaluate_row_law(&law, &mut read, &settings),
                    Some(Ok(false))
                );
            }
            1 => {
                let mut read = |path: &norn_ir::v2::core::ReadPath| {
                    if path.hops.is_empty() {
                        Ok(row.get(path.property.as_str()).cloned())
                    } else {
                        Ok(None)
                    }
                };
                assert_eq!(evaluate_row_law(&law, &mut read, &settings), Some(Ok(true)));
            }
            _ => {
                let result = evaluate_invariant_row(&law, &row);
                assert!(
                    result.is_err(),
                    "unread link on direct save must return Err, got {result:?}"
                );
            }
        });
    }
}
