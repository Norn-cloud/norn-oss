//! A v2 object's write laws (its invariants, laws and ledger laws) evaluated
//! on one stored row, as a definitions install rechecks the live objects a
//! changed law governs. Each law is admitted and evaluated by `norn-core`
//! exactly as a v2 commit's post-state law check does: under its trigger
//! alias, every path it reads converted to its declared core type, a path it
//! only tests for presence supplied when the property is present. A law with
//! no trigger alias governs no row, as at commit.

use std::collections::BTreeMap;

use norn_checker::ifc::v2::admission::ProgramFacts;
use norn_core::{Abs, CoreEnv, Date, Dec, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{RuntimeValue, SliceKey};

const FUEL_BUDGET: u64 = 10_000;

/// Reads one path of the row a law is evaluated on: `Ok(None)` when the
/// property (or a link on the way to it) is absent.
pub type RowRead<'r> = dyn FnMut(&ReadPath) -> Result<Option<RuntimeValue>, String> + 'r;

/// Whether `law` holds on the row `read` reads. `None` for a law with no
/// trigger alias; `Err` when it cannot be evaluated on that row, which a
/// caller refuses like a violation.
///
/// # Errors
/// The law carries no admissible program, a read fails or does not fit its
/// declared type, or evaluation traps, runs out of fuel or leaves its output
/// type.
pub fn evaluate_row_law(
    law: &RulePayloadV3,
    read: &mut RowRead<'_>,
) -> Option<Result<bool, String>> {
    let alias = law
        .slice
        .iter()
        .find(|entry| matches!(entry.key, SliceKey::TriggerObject))?
        .name
        .clone();
    Some(evaluate(law, &alias, read))
}

fn evaluate(law: &RulePayloadV3, alias: &str, read: &mut RowRead<'_>) -> Result<bool, String> {
    let id = &law.rule_id;
    let program = law
        .program
        .clone()
        .ok_or_else(|| format!("{id} carries no compiled program"))?;
    let mut paths = BTreeMap::new();
    footprint(&program.body, &program, &mut paths);
    let env = CoreEnv {
        aliases: BTreeMap::from([(alias.to_owned(), ReadSource::Snapshot)]),
        budget: FUEL_BUDGET,
    };
    let facts = ProgramFacts::admit(program, &env).map_err(|e| format!("{id}: {e}"))?;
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
    let validated = ValidatedInputs::new(admitted, Vec::new(), reads)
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

/// Every path `block` reads (`Some` type) or only tests for presence (`None`).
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
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::ReadSetting { .. }
            | Op::Unwrap { .. }
            | Op::Field { .. } => {}
        }
    }
}

fn core(ty: &CoreType, value: &RuntimeValue) -> Option<Value> {
    match (ty, value) {
        (CoreType::Option { .. }, RuntimeValue::Null) => Some(Value::None),
        (CoreType::Option { inner }, present) => {
            core(inner, present).map(|v| Value::Some(Box::new(v)))
        }
        (CoreType::Bool, RuntimeValue::Bool(flag)) => Some(Value::Bool(*flag)),
        (CoreType::Int(_), RuntimeValue::Number(number)) => {
            number.to_string().parse().ok().map(Value::Int)
        }
        (CoreType::Decimal(decimal), RuntimeValue::Number(number)) => {
            rescale(Dec::parse(&number.to_string())?, decimal.scale).map(Value::Dec)
        }
        (CoreType::Decimal(decimal), RuntimeValue::String(text)) => {
            rescale(Dec::parse(text)?, decimal.scale).map(Value::Dec)
        }
        (CoreType::Quantity(_), RuntimeValue::Number(number)) => {
            Dec::parse(&number.to_string()).map(Value::Dec)
        }
        (CoreType::Quantity(_), RuntimeValue::String(text)) => Dec::parse(text).map(Value::Dec),
        (
            CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency,
            RuntimeValue::String(text),
        ) => Some(Value::Text(text.clone())),
        (CoreType::Date, RuntimeValue::String(text)) => Date::parse(text).map(Value::Date),
        (
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt,
            _,
        ) => None,
    }
}

/// `number` at `scale` decimal places, exactly; `None` when it has more.
fn rescale(number: Dec, scale: u8) -> Option<Dec> {
    let grow = scale.checked_sub(number.scale())?;
    let factor = 10_i128.checked_pow(u32::from(grow))?;
    Dec::new(number.mantissa().checked_mul(factor)?, scale)
}

fn present(ty: &CoreType) -> &CoreType {
    match ty {
        CoreType::Option { inner } => inner,
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => ty,
    }
}
