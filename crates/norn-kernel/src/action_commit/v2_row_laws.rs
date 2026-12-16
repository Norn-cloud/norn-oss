#![doc = " A v2 object's write laws (its invariants, laws and ledger laws) evaluated"]
#![doc = " on one stored row, as a definitions install rechecks the live objects a"]
#![doc = " changed law governs. Each law is admitted and evaluated by `norn-core`"]
#![doc = " exactly as a v2 commit's post-state law check does: under its trigger"]
#![doc = " alias, every path it reads converted to its declared core type, a path it"]
#![doc = " only tests for presence supplied when the property is present, and every"]
#![doc = " setting it reads answered by the version active on the evaluation date. A"]
#![doc = " law with no trigger alias governs no row, as at commit."]

use std::collections::BTreeMap;

use norn_checker::ifc::v2::admission::ProgramFacts;
use norn_core::{Abs, CoreEnv, Date, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, RuntimeValue, SliceKey};

use super::v2_exec::V2Policy;
use super::v2_exec::effects::{settings, today, today_in};
use super::v2_exec::values::present;
use norn_core::persisted::core;

const FUEL_BUDGET: u64 = 10_000;

#[doc = " Reads one path of the row a law is evaluated on: `Ok(None)` when the"]
#[doc = " property (or a link on the way to it) is absent."]
pub type RowRead<'r> = dyn FnMut(&ReadPath) -> Result<Option<RuntimeValue>, String> + 'r;

#[doc = " The reviewed settings a law reads and the calendar date it is evaluated on."]
pub struct RowSettings<'p> {
    #[doc = " The policy holding every admitted setting version."]
    pub policy: &'p V2Policy,
    #[doc = " The date an undated setting read resolves on."]
    pub today: Date,
}

impl<'p> RowSettings<'p> {
    #[doc = " `policy`'s settings as of the UTC date of `millis` since the epoch;"]
    #[doc = " `None` when that date is out of range."]
    #[must_use]
    pub fn at(policy: &'p V2Policy, millis: u64) -> Option<Self> {
        let today = today::<()>(millis).ok()?;
        Some(Self { policy, today })
    }

    #[doc = " `policy`'s settings as of the local calendar date of `millis` in"]
    #[doc = " `object_type`'s declared IANA timezone (UTC when omitted); `None` when"]
    #[doc = " the timezone is unknown or the date is out of range."]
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

#[doc = " Whether any of `laws` reads a reviewed setting."]
#[must_use]
pub fn reads_settings(laws: &[RulePayloadV3]) -> bool {
    laws.iter()
        .any(|law| block_reads_settings(&law.program.body, &law.program))
}

#[doc = " Whether `block` (or a block it nests) reads a setting."]
pub(crate) fn block_reads_settings(block: &Block, program: &CoreProgram) -> bool {
    block.lets.iter().any(|binding| match &binding.op {
        Op::ReadSetting { .. } => true,
        Op::If {
            then, otherwise, ..
        } => block_reads_settings(then, program) || block_reads_settings(otherwise, program),
        Op::Fold { step, .. } => block_reads_settings(step, program),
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
        | Op::Field { .. } => false,
    })
}

#[doc = " Whether `law` holds on the row `read` reads, with `settings` answering"]
#[doc = " its setting reads. `None` for a law with no trigger alias; `Err` when it"]
#[doc = " cannot be evaluated on that row, which a caller refuses like a violation."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " The law carries no admissible program, a read fails or does not fit its"]
#[doc = " declared type, a setting it reads does not decode at its type, or"]
#[doc = " evaluation traps, runs out of fuel or leaves its output type."]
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

#[doc = " Evaluate an object/interface invariant rule against a single post-write row."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error if admission, property conversion, or `norn-core` evaluation fails."]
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
            return Ok(None);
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

#[doc = " Every path `block` reads (`Some` type) or only tests for presence (`None`)."]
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
            Op::Fold { step, .. } => footprint(step, program, paths),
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
            | Op::Field { .. } => {}
        }
    }
}
