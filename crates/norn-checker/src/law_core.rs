//! Shared typed Core admission, footprint extraction, evaluation and literal
//! inspection for governing `LawIR` predicates.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{
    Abs, AdmittedCore, CoreEnv, EvalExit, Totality, ValidatedInputs, Value, admit_core, eval,
};
use norn_expr::{FieldSource, Type, ZenTypeEnv};
use norn_ir::v2::core::{Block, CoreProgram, Literal, Op, ReadPath, ReadSource, TrapSite};
use norn_ir::v2::ty::CoreType;
use norn_ir::{LawSettingBinding, PropertyId};

use crate::lifecycle_guard::Predicate;

/// Maximum fuel budget for admitting a single law predicate program.
pub(crate) const LAW_CORE_BUDGET: u64 = 10_000;

pub(crate) fn precondition_calendar_sites(_program: &CoreProgram, _traps: &[TrapSite]) -> bool {
    false
}

pub(crate) fn core_type_matches_zen(
    actual: &CoreType,
    declared: &Type,
    env: &ZenTypeEnv,
    inherited: bool,
) -> bool {
    match (actual, declared) {
        (CoreType::Option { inner }, Type::Optional(field)) => {
            core_type_matches_zen(inner, field, env, inherited)
        }
        (CoreType::Option { inner }, field) if inherited => {
            core_type_matches_zen(inner, field, env, inherited)
        }
        (CoreType::Bool, Type::Bool)
        | (CoreType::Date, Type::Date)
        | (CoreType::Duration, Type::Duration)
        | (CoreType::Instant, Type::Timestamp { .. })
        | (CoreType::Text { .. } | CoreType::Currency, Type::Text { .. })
        | (CoreType::Int(_), Type::Integer)
        | (CoreType::Int(_) | CoreType::Decimal(_), Type::Number)
        | (CoreType::Decimal(_) | CoreType::Quantity(_), Type::DecimalBinding { .. }) => true,
        (
            CoreType::Decimal(dec),
            Type::Decimal {
                scale, unit: None, ..
            },
        ) => u64::from(dec.scale) == *scale,
        (
            CoreType::Quantity(qty),
            Type::Decimal {
                scale,
                unit: Some(unit),
                ..
            },
        ) => u64::from(qty.amount.scale) == *scale && qty.unit == *unit,
        (CoreType::Enum { values }, Type::Enum { values: actual }) => {
            actual.iter().all(|item| values.contains(item))
        }
        (CoreType::Record { members }, Type::Record(name)) => {
            let Some(record) = env.record(name.as_str()) else {
                return false;
            };
            members.iter().all(|(key, ty)| {
                record.fields.get(key).is_some_and(|field| {
                    matches!(field.source, FieldSource::Property { .. })
                        && core_type_matches_zen(ty, &field.ty, env, inherited)
                })
            })
        }
        (CoreType::List { elem, .. }, Type::List(inner)) => {
            core_type_matches_zen(elem, inner, env, inherited)
        }
        _ => false,
    }
}

/// Admit a law Core program against the subject record environment.
pub(crate) fn admit_law_program(
    program: &CoreProgram,
    env: &ZenTypeEnv,
    subject_name: &str,
    _settings: &[LawSettingBinding],
    inherited: bool,
) -> Result<AdmittedCore, String> {
    if !program.params.is_empty() {
        return Err("law program cannot declare parameters".to_owned());
    }
    let core_env = CoreEnv {
        aliases: [("self".to_owned(), ReadSource::Snapshot)].into(),
        budget: LAW_CORE_BUDGET,
    };
    let core = admit_core(program.clone(), &core_env).map_err(|error| error.to_string())?;
    if core.totality() != Totality::Total {
        return Err("law program must be statically total".to_owned());
    }
    if core.range() != &Abs::Bool {
        return Err("law program must return a Boolean".to_owned());
    }
    if let Some(record) = env.record(subject_name) {
        for (path, ty) in core.read_types() {
            if path.alias != "self" {
                return Err(format!(
                    "law program reads unsupported alias '{}'",
                    path.alias
                ));
            }
            if path.hops.is_empty() {
                let Some(field) = record.fields.get(path.property.as_str()) else {
                    return Err(format!(
                        "unknown property '{}' on subject '{subject_name}'",
                        path.property.as_str()
                    ));
                };
                if !core_type_matches_zen(ty, &field.ty, env, inherited) {
                    return Err(format!(
                        "property '{}' type does not match subject '{subject_name}'",
                        path.property.as_str()
                    ));
                }
            }
        }
    }
    Ok(core)
}

/// Extract all `self` property paths and projected element fields referenced by a law program.
#[must_use]
pub(crate) fn program_self_paths(
    program: &CoreProgram,
) -> (Vec<Vec<String>>, Vec<(String, String)>) {
    fn path_segments(path: &ReadPath) -> Vec<String> {
        let mut segs: Vec<String> = path.hops.iter().map(|h| h.0.clone()).collect();
        segs.push(path.property.0.clone());
        segs
    }
    fn visit(
        block: &Block,
        paths: &mut BTreeSet<Vec<String>>,
        elements: &mut BTreeSet<(String, String)>,
    ) {
        for binding in &block.lets {
            match &binding.op {
                Op::Read { path } if path.alias == "self" => {
                    paths.insert(path_segments(path));
                    if path.hops.is_empty()
                        && let CoreType::List { elem, .. } = &binding.ty
                        && let CoreType::Record { members } = elem.as_ref()
                    {
                        for member in members.keys() {
                            elements.insert((path.property.0.clone(), member.clone()));
                        }
                    }
                }
                Op::Exists { path } if path.alias == "self" => {
                    paths.insert(path_segments(path));
                }
                Op::If {
                    then, otherwise, ..
                } => {
                    visit(then, paths, elements);
                    visit(otherwise, paths, elements);
                }
                Op::Fold { step, .. } => visit(step, paths, elements),
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
                | Op::Exists { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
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
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::Field { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. }
                | Op::ReadSetting { .. } => {}
            }
        }
    }
    let (mut paths, mut elements) = (BTreeSet::new(), BTreeSet::new());
    visit(&program.body, &mut paths, &mut elements);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                visit(guard, &mut paths, &mut elements);
            }
            visit(&arm.body, &mut paths, &mut elements);
        }
    }
    (paths.into_iter().collect(), elements.into_iter().collect())
}

#[must_use]
pub(crate) fn is_row_lowerable_core(program: &CoreProgram) -> bool {
    crate::lifecycle_guard::admit(program).is_ok()
        && crate::lifecycle_guard::predicate(program).is_some()
}

pub(crate) fn evaluate_snapshot<'a>(
    core: &AdmittedCore,
    work: &mut u64,
    lookup: impl Fn(&ReadPath) -> Result<Option<&'a norn_ir::RuntimeValue>, String>,
) -> Result<bool, String> {
    if !core.program().params.is_empty() {
        return Err("law program cannot have parameters".to_owned());
    }
    if !core.settings().is_empty() {
        return Err("setting-bound law cannot be evaluated without resolved settings".to_owned());
    }
    if core.range() != &Abs::Bool {
        return Err("law program must return a Boolean".to_owned());
    }
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        if let Some(raw) = lookup(path)? {
            let value = norn_core::persisted::core(ty, raw).ok_or_else(|| {
                format!(
                    "state property `{}` is outside the law's Core type",
                    path.property.as_str()
                )
            })?;
            if let Some(snapshot_val) = value.into_snapshot_read() {
                reads.insert(path.clone(), snapshot_val);
            }
        }
    }
    for path in core.program().read_paths() {
        if core.read_types().contains_key(&path) {
            continue;
        }
        if let Some(raw) = lookup(&path)?
            && !matches!(raw, norn_ir::RuntimeValue::Null)
        {
            reads.insert(path, Value::Bool(true));
        }
    }
    let inputs =
        ValidatedInputs::new(core, Vec::new(), reads).map_err(|error| error.to_string())?;
    let cost = core.report().cost_bound;
    *work = work
        .checked_sub(cost)
        .ok_or("law analysis budget exhausted")?;
    match eval(core, &inputs).map_err(|error| error.to_string())?.exit {
        EvalExit::Value(Value::Bool(flag)) => Ok(flag),
        EvalExit::Value(_) => Err("law program returned a non-Boolean value".to_owned()),
        EvalExit::Trap(trap) => Err(format!("law program trapped: {trap:?}")),
        EvalExit::OutOfFuel => Err("law program exhausted its Core budget".to_owned()),
    }
}

#[must_use]
pub(crate) fn extract_magic_numeric_literals(program: &CoreProgram) -> Vec<String> {
    let mut literals = Vec::new();
    crate::v2_ext::each_op(program, &mut |op| {
        if let Op::Const { value } = op {
            match value {
                Literal::Int(n) if !matches!(*n, -1 | 0 | 1 | 100) => {
                    literals.push(n.to_string());
                }
                Literal::Decimal(text) => {
                    let trimmed = text.0.trim();
                    let normalized = trimmed.trim_start_matches('-');
                    let is_trivial = trimmed == "100"
                        || trimmed
                            .strip_prefix("100.")
                            .is_some_and(|frac| frac.bytes().all(|b| b == b'0'))
                        || matches!(normalized, "0" | "1")
                        || normalized
                            .strip_prefix("0.")
                            .is_some_and(|frac| frac.bytes().all(|b| b == b'0'))
                        || normalized
                            .strip_prefix("1.")
                            .is_some_and(|frac| frac.bytes().all(|b| b == b'0'));
                    if !is_trivial {
                        literals.push(trimmed.to_owned());
                    }
                }
                Literal::Bool(_)
                | Literal::Int(_)
                | Literal::Text(_)
                | Literal::Enum(_)
                | Literal::Date(_)
                | Literal::None => {}
            }
        }
    });
    literals
}

#[must_use]
pub(crate) fn conservation_terms_core(
    program: &CoreProgram,
) -> Option<(PropertyId, Vec<PropertyId>)> {
    fn sum_terms(pred: &Predicate, out: &mut Vec<PropertyId>) -> bool {
        match pred {
            Predicate::Read(path) if path.alias == "self" && path.hops.is_empty() => {
                out.push(path.property.clone());
                true
            }
            Predicate::Add(lhs, rhs) => sum_terms(lhs, out) && sum_terms(rhs, out),
            Predicate::Bool(_)
            | Predicate::Read(_)
            | Predicate::Sub(..)
            | Predicate::Not(_)
            | Predicate::And(..)
            | Predicate::Or(..)
            | Predicate::Eq(..)
            | Predicate::Ne(..)
            | Predicate::Lt(..)
            | Predicate::Le(..)
            | Predicate::Gt(..)
            | Predicate::Ge(..)
            | Predicate::Int(_)
            | Predicate::Decimal(_)
            | Predicate::Text(_)
            | Predicate::Enum(_)
            | Predicate::None => false,
        }
    }
    let Predicate::Eq(lhs, rhs) = crate::lifecycle_guard::predicate(program)? else {
        return None;
    };
    let (mut left, mut right) = (Vec::new(), Vec::new());
    if !sum_terms(&lhs, &mut left) || !sum_terms(&rhs, &mut right) {
        return None;
    }
    let (input, outputs) = match (left.as_slice(), right.as_slice()) {
        ([single], many) if many.len() >= 2 => (single.clone(), right),
        (many, [single]) if many.len() >= 2 => (single.clone(), left),
        _ => return None,
    };
    let mut seen = BTreeSet::from([input.0.as_str()]);
    if outputs.iter().any(|item| !seen.insert(item.0.as_str())) {
        return None;
    }
    Some((input, outputs))
}
