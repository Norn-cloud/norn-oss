//! Typed value conversion, budgeted Core evaluation, and literal program builders.

use std::collections::BTreeMap;

use norn_core::{AdmittedCore, Date, Dec, EvalExit, ValidatedInputs, Value, eval};
use norn_expr::{Number, Value as ExprValue};
use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, ReadPath};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::CoreType;
use norn_ir::{PropertyId, RuntimeValue};

use super::DEFAULT_TEXT_MAX_BYTES;

/// Evaluate a unary input cell [`AdmittedCore`] with `$` bound to `subject`.
pub(crate) fn eval_unary_cell_with_json(
    core: &AdmittedCore,
    subject: &serde_json::Value,
    context: &serde_json::Value,
) -> Result<(bool, u64), String> {
    let Some(param) = core.program().params.iter().next() else {
        return Err("unary cell program missing \"$\" parameter".to_owned());
    };
    let subject_val = json_value_to_core(&param.ty, subject).ok_or_else(|| {
        format!(
            "subject value does not match unary parameter type {:?}",
            param.ty
        )
    })?;
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        match lookup_json_path(context, path) {
            Some(raw) => {
                let decoded = json_value_to_core(ty, raw).ok_or_else(|| {
                    format!(
                        "value for read path {:?}.{} does not match {ty:?}",
                        path.alias,
                        path.property.as_str()
                    )
                })?;
                if let Some(present) = decoded.into_snapshot_read() {
                    reads.insert(path.clone(), present);
                }
            }
            None if matches!(ty, CoreType::Option { .. }) => {}
            None => {
                return Err(format!(
                    "missing required read {:?}.{}",
                    path.alias,
                    path.property.as_str()
                ));
            }
        }
    }
    let inputs = ValidatedInputs::new(core, vec![subject_val], reads).map_err(|e| e.to_string())?;
    let report = eval(core, &inputs).map_err(|e| e.to_string())?;
    match report.exit {
        EvalExit::Value(Value::Bool(flag)) => Ok((flag, report.fuel_used)),
        EvalExit::Value(other) => Err(format!("unary cell returned non-boolean {other:?}")),
        EvalExit::Trap(site) => Err(format!("unary cell trapped at {site:?}")),
        EvalExit::OutOfFuel => Err("unary cell budget exhausted".to_owned()),
    }
}

/// Decode a [`CoreProgram`] from a canonical [`norn_ir::JsonValue`].
#[must_use]
pub(crate) fn decode_core_program(value: &norn_ir::JsonValue) -> Option<CoreProgram> {
    let raw = serde_json::to_value(value).ok()?;
    serde_json::from_value::<CoreProgram>(raw).ok()
}

/// Convert a [`norn_expr::Value`] into a typed [`norn_core::Value`] for `ty`.
#[must_use]
pub(crate) fn expr_value_to_core(ty: &CoreType, value: &ExprValue) -> Option<Value> {
    match (ty, value) {
        (CoreType::Option { .. }, ExprValue::Null) => Some(Value::None),
        (CoreType::Option { inner }, present) => {
            expr_value_to_core(inner, present).map(|v| Value::Some(Box::new(v)))
        }
        (CoreType::Bool, ExprValue::Bool(flag)) => Some(Value::Bool(*flag)),
        (CoreType::Int(_), ExprValue::Number(num)) => {
            num.as_str().parse::<i64>().ok().map(Value::Int)
        }
        (CoreType::Decimal(dec), ExprValue::Number(num)) => {
            norn_core::persisted::rescale(Dec::parse(num.as_str())?, dec.scale).map(Value::Dec)
        }
        (CoreType::Decimal(dec), ExprValue::String(text)) => {
            norn_core::persisted::rescale(Dec::parse(text)?, dec.scale).map(Value::Dec)
        }
        (CoreType::Quantity(qty), ExprValue::Number(num)) => {
            norn_core::persisted::rescale(Dec::parse(num.as_str())?, qty.amount.scale)
                .map(Value::Dec)
        }
        (CoreType::Quantity(qty), ExprValue::String(text)) => {
            norn_core::persisted::rescale(Dec::parse(text)?, qty.amount.scale).map(Value::Dec)
        }
        (CoreType::Enum { values }, ExprValue::String(text)) => {
            values.contains(text).then(|| Value::Text(text.clone()))
        }
        (CoreType::Text { .. } | CoreType::Currency, ExprValue::String(text)) => {
            Some(Value::Text(text.clone()))
        }
        (CoreType::Date, ExprValue::String(text)) => Date::parse(text).map(Value::Date),
        (CoreType::Instant, ExprValue::String(text)) => {
            norn_core::persisted::parse_instant_nanos(text).map(Value::Instant)
        }
        (CoreType::Duration, ExprValue::String(text)) => {
            norn_core::persisted::parse_duration_nanos(text).map(Value::Duration)
        }
        (CoreType::Duration, ExprValue::Number(num)) => {
            num.as_str().parse::<i128>().ok().map(Value::Duration)
        }
        (CoreType::List { elem, max_len }, ExprValue::Array(items)) => {
            if items.len() > usize::try_from(*max_len).ok()? {
                return None;
            }
            let out = items
                .iter()
                .map(|item| expr_value_to_core(elem, item))
                .collect::<Option<Vec<_>>>()?;
            Some(Value::List(out))
        }
        (CoreType::Record { members }, ExprValue::Object(map)) => {
            if map.len() != members.len() {
                return None;
            }
            let mut out = BTreeMap::new();
            for (name, field_ty) in members {
                let raw = map.get(name)?;
                out.insert(name.clone(), expr_value_to_core(field_ty, raw)?);
            }
            Some(Value::Record(out))
        }
        _ => None,
    }
}

/// Convert a [`serde_json::Value`] into a typed [`norn_core::Value`] for `ty`.
#[must_use]
pub(crate) fn json_value_to_core(ty: &CoreType, value: &serde_json::Value) -> Option<Value> {
    let runtime: RuntimeValue = serde_json::from_value(value.clone()).ok()?;
    norn_core::persisted::core(ty, &runtime)
}

/// Convert a [`norn_core::Value`] into a [`norn_expr::Value`].
pub(crate) fn core_value_to_expr(value: &Value) -> Result<ExprValue, String> {
    match value {
        Value::None => Ok(ExprValue::Null),
        Value::Some(inner) => core_value_to_expr(inner),
        Value::Bool(flag) => Ok(ExprValue::Bool(*flag)),
        Value::Int(n) => Ok(ExprValue::Number(Number::from(*n))),
        Value::Dec(dec) => dec
            .to_string()
            .parse::<Number>()
            .map(ExprValue::Number)
            .map_err(|error| error.to_string()),
        Value::Text(text) => Ok(ExprValue::String(text.clone())),
        Value::Date(date) => Ok(ExprValue::String(date.to_string())),
        Value::Instant(nanos) => Ok(ExprValue::String(format_instant_nanos(*nanos)?)),
        Value::Duration(nanos) => Ok(ExprValue::String(nanos.to_string())),
        Value::List(items) => items
            .iter()
            .map(core_value_to_expr)
            .collect::<Result<Vec<_>, _>>()
            .map(ExprValue::Array),
        Value::Record(fields) => fields
            .iter()
            .map(|(k, v)| Ok((k.clone(), core_value_to_expr(v)?)))
            .collect::<Result<BTreeMap<_, _>, String>>()
            .map(ExprValue::Object),
        Value::Json(text) => {
            let runtime: RuntimeValue =
                serde_json::from_str(text).map_err(|error| error.to_string())?;
            ExprValue::try_from(&runtime).map_err(|error| error.to_string())
        }
    }
}

/// Convert a [`norn_core::Value`] into a [`norn_ir::RuntimeValue`].
pub(crate) fn core_value_to_runtime(value: &Value) -> Result<RuntimeValue, String> {
    match value {
        Value::None => Ok(RuntimeValue::Null),
        Value::Some(inner) => core_value_to_runtime(inner),
        Value::Bool(flag) => Ok(RuntimeValue::Bool(*flag)),
        Value::Int(n) => Ok(RuntimeValue::Number(norn_ir::Decimal::from(*n))),
        Value::Dec(dec) => dec
            .to_string()
            .parse::<norn_ir::Decimal>()
            .map(RuntimeValue::Number)
            .map_err(|error| error.to_string()),
        Value::Text(text) => Ok(RuntimeValue::String(text.clone())),
        Value::Date(date) => Ok(RuntimeValue::String(date.to_string())),
        Value::Instant(nanos) => Ok(RuntimeValue::String(format_instant_nanos(*nanos)?)),
        Value::Duration(nanos) => Ok(RuntimeValue::String(nanos.to_string())),
        Value::List(items) => items
            .iter()
            .map(core_value_to_runtime)
            .collect::<Result<Vec<_>, _>>()
            .map(RuntimeValue::Array),
        Value::Record(fields) => fields
            .iter()
            .map(|(k, v)| Ok((k.clone(), core_value_to_runtime(v)?)))
            .collect::<Result<BTreeMap<_, _>, String>>()
            .map(RuntimeValue::Object),
        Value::Json(text) => serde_json::from_str(text).map_err(|error| error.to_string()),
    }
}

/// Convert a [`norn_core::Value`] into a [`serde_json::Value`].
pub(crate) fn core_value_to_json(value: &Value) -> Result<serde_json::Value, String> {
    let runtime = core_value_to_runtime(value)?;
    serde_json::to_value(runtime).map_err(|error| error.to_string())
}

fn format_instant_nanos(nanos: i128) -> Result<String, String> {
    const NANOS_PER_SEC: i128 = 1_000_000_000;
    const SECS_PER_DAY: i128 = 86_400;
    let total_secs = nanos.div_euclid(NANOS_PER_SEC);
    let frac = u32::try_from(nanos.rem_euclid(NANOS_PER_SEC))
        .map_err(|error| format!("instant nanoseconds out of range: {error}"))?;
    let days = i64::try_from(total_secs.div_euclid(SECS_PER_DAY))
        .map_err(|error| format!("instant days out of range: {error}"))?;
    let day_secs = u32::try_from(total_secs.rem_euclid(SECS_PER_DAY))
        .map_err(|error| format!("instant seconds out of range: {error}"))?;
    let (year, month, day) = civil_from_days(days);
    let hour = day_secs / 3600;
    let minute = (day_secs % 3600) / 60;
    let second = day_secs % 60;
    if frac == 0 {
        Ok(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
        ))
    } else {
        let frac_str = format!("{frac:09}");
        let trimmed = frac_str.trim_end_matches('0');
        Ok(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{trimmed}Z"
        ))
    }
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

fn lookup_expr_path<'a>(context: &'a ExprValue, path: &ReadPath) -> Option<&'a ExprValue> {
    let ExprValue::Object(root) = context else {
        return None;
    };
    let mut current = match root.get(&path.alias) {
        Some(value) => value,
        None if path.alias == "self" => context,
        None => return None,
    };
    for hop in &path.hops {
        let ExprValue::Object(obj) = current else {
            return None;
        };
        current = obj.get(hop.as_str())?;
    }
    let ExprValue::Object(obj) = current else {
        return None;
    };
    obj.get(path.property.as_str())
}

fn lookup_json_path<'a>(
    context: &'a serde_json::Value,
    path: &ReadPath,
) -> Option<&'a serde_json::Value> {
    let root = context.as_object()?;
    let mut current = match root.get(&path.alias) {
        Some(value) => value,
        None if path.alias == "self" => context,
        None => return None,
    };
    for hop in &path.hops {
        current = current.as_object()?.get(hop.as_str())?;
    }
    current.as_object()?.get(path.property.as_str())
}

/// Evaluate `core` against a nested [`norn_expr::Value`] object context (keyed by alias).
/// Returns `(result_value, fuel_spent)`.
pub(crate) fn eval_core_with_expr_context(
    core: &AdmittedCore,
    context: &ExprValue,
) -> Result<(ExprValue, u64), String> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        match lookup_expr_path(context, path) {
            Some(raw) => {
                let decoded = expr_value_to_core(ty, raw).ok_or_else(|| {
                    format!(
                        "value for read path {:?}.{} does not match {ty:?}",
                        path.alias,
                        path.property.as_str()
                    )
                })?;
                if let Some(present) = decoded.into_snapshot_read() {
                    reads.insert(path.clone(), present);
                }
            }
            None if matches!(ty, CoreType::Option { .. }) => {}
            None => {
                return Err(format!(
                    "missing required read {:?}.{}",
                    path.alias,
                    path.property.as_str()
                ));
            }
        }
    }
    let inputs = ValidatedInputs::new(core, Vec::new(), reads).map_err(|e| e.to_string())?;
    let report = eval(core, &inputs).map_err(|e| e.to_string())?;
    match report.exit {
        EvalExit::Value(value) => Ok((core_value_to_expr(&value)?, report.fuel_used)),
        EvalExit::Trap(site) => Err(format!("core evaluation trapped at {site:?}")),
        EvalExit::OutOfFuel => Err("core evaluation budget exhausted".to_owned()),
    }
}

/// Evaluate `core` against a nested [`serde_json::Value`] context (keyed by alias).
/// Returns `(result_json, fuel_spent)`.
pub(crate) fn eval_core_with_json_context(
    core: &AdmittedCore,
    context: &serde_json::Value,
) -> Result<(serde_json::Value, u64), String> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        match lookup_json_path(context, path) {
            Some(raw) => {
                let decoded = json_value_to_core(ty, raw).ok_or_else(|| {
                    format!(
                        "value for read path {:?}.{} does not match {ty:?}",
                        path.alias,
                        path.property.as_str()
                    )
                })?;
                if let Some(present) = decoded.into_snapshot_read() {
                    reads.insert(path.clone(), present);
                }
            }
            None if matches!(ty, CoreType::Option { .. }) => {}
            None => {
                return Err(format!(
                    "missing required read {:?}.{}",
                    path.alias,
                    path.property.as_str()
                ));
            }
        }
    }
    let inputs = ValidatedInputs::new(core, Vec::new(), reads).map_err(|e| e.to_string())?;
    let report = eval(core, &inputs).map_err(|e| e.to_string())?;
    match report.exit {
        EvalExit::Value(value) => Ok((core_value_to_json(&value)?, report.fuel_used)),
        EvalExit::Trap(site) => Err(format!("core evaluation trapped at {site:?}")),
        EvalExit::OutOfFuel => Err("core evaluation budget exhausted".to_owned()),
    }
}

/// Evaluate a single-alias snapshot [`AdmittedCore`] over `row` (e.g. `self` or `input`).
pub(crate) fn eval_core_with_runtime_row(
    core: &AdmittedCore,
    alias: &str,
    row: &BTreeMap<String, RuntimeValue>,
) -> Result<(Value, u64), String> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        if path.alias != alias || !path.hops.is_empty() {
            return Err(format!(
                "unexpected read path {:?}.{}",
                path.alias,
                path.property.as_str()
            ));
        }
        match row.get(path.property.as_str()) {
            Some(raw) => {
                let decoded = norn_core::persisted::core(ty, raw).ok_or_else(|| {
                    format!(
                        "value for {alias}.{} does not match {ty:?}",
                        path.property.as_str()
                    )
                })?;
                if let Some(present) = decoded.into_snapshot_read() {
                    reads.insert(path.clone(), present);
                }
            }
            None if matches!(ty, CoreType::Option { .. }) => {}
            None => {
                return Err(format!(
                    "missing required field {alias}.{}",
                    path.property.as_str()
                ));
            }
        }
    }
    let inputs = ValidatedInputs::new(core, Vec::new(), reads).map_err(|e| e.to_string())?;
    let report = eval(core, &inputs).map_err(|e| e.to_string())?;
    match report.exit {
        EvalExit::Value(value) => Ok((value, report.fuel_used)),
        EvalExit::Trap(site) => Err(format!("core evaluation trapped at {site:?}")),
        EvalExit::OutOfFuel => Err("core evaluation budget exhausted".to_owned()),
    }
}

/// Build a constant Boolean [`CoreProgram`].
#[must_use]
pub(crate) fn core_bool_const(value: bool) -> CoreProgram {
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::Bool,
                op: Op::Const {
                    value: Literal::Bool(value),
                },
            }],
            result: ValueId::from_raw(0),
        },
    }
}

/// Build a constant Text [`CoreProgram`].
#[must_use]
pub(crate) fn core_text_const(value: impl Into<String>) -> CoreProgram {
    let text = value.into();
    let max_bytes = u32::try_from(text.len())
        .unwrap_or(DEFAULT_TEXT_MAX_BYTES)
        .max(1);
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::Text { max_bytes },
                op: Op::Const {
                    value: Literal::Text(text),
                },
            }],
            result: ValueId::from_raw(0),
        },
    }
}

/// Build a direct text read [`CoreProgram`] for `alias.property`.
#[must_use]
pub(crate) fn core_read_text(alias: &str, property: &str, max_bytes: u32) -> CoreProgram {
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::Text { max_bytes },
                op: Op::Read {
                    path: ReadPath {
                        alias: alias.to_owned(),
                        hops: Vec::new(),
                        property: PropertyId(property.to_owned()),
                    },
                },
            }],
            result: ValueId::from_raw(0),
        },
    }
}

/// Build an optional direct text read [`CoreProgram`] for `alias.property`.
#[must_use]
pub(crate) fn core_read_opt_text(alias: &str, property: &str, max_bytes: u32) -> CoreProgram {
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::Option {
                    inner: Box::new(CoreType::Text { max_bytes }),
                },
                op: Op::Read {
                    path: ReadPath {
                        alias: alias.to_owned(),
                        hops: Vec::new(),
                        property: PropertyId(property.to_owned()),
                    },
                },
            }],
            result: ValueId::from_raw(0),
        },
    }
}
