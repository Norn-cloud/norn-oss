//! Runtime value-bound enforcement for closed `norn-expr` schemas.

use norn_ir::ValueLimits;
use norn_ir::canonical::{JsonValue as CanonicalJson, serialize};

use super::Violation;
use crate::Value;

fn expr_to_canonical(value: &Value) -> CanonicalJson {
    match value {
        Value::Null => CanonicalJson::Null,
        Value::Bool(flag) => CanonicalJson::Bool(*flag),
        Value::Number(number) => CanonicalJson::Number(number.as_str().to_owned()),
        Value::String(text) => CanonicalJson::String(text.clone()),
        Value::Array(items) => CanonicalJson::Array(items.iter().map(expr_to_canonical).collect()),
        Value::Object(entries) => CanonicalJson::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), expr_to_canonical(item)))
                .collect(),
        ),
    }
}

pub(super) fn check_collection_bytes(
    value: &Value,
    path: &str,
    limits: &ValueLimits,
) -> Result<(), Violation> {
    let bytes = serialize(&expr_to_canonical(value))
        .map_err(|error| Violation::new(path, error.to_string()))?;
    limits
        .check_collection_bytes(u64::try_from(bytes.len()).unwrap_or(u64::MAX), None)
        .map_err(|error| Violation::new(path, error.to_string()))
}

pub(super) fn check_value_bounds(
    value: &Value,
    path: &str,
    limits: &ValueLimits,
) -> Result<(), Violation> {
    check_value_bounds_inner(value, path, limits, true)
}

fn check_value_bounds_inner(
    value: &Value,
    path: &str,
    limits: &ValueLimits,
    measure_collection_bytes: bool,
) -> Result<(), Violation> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
        Value::String(text) => limits
            .check_text(text, None)
            .map_err(|error| Violation::new(path, error.to_string())),
        Value::Array(items) => {
            limits
                .check_collection_items(items.len(), None)
                .map_err(|error| Violation::new(path, error.to_string()))?;
            for (index, item) in items.iter().enumerate() {
                check_value_bounds_inner(item, &format!("{path}[{index}]"), limits, false)?;
            }
            if measure_collection_bytes {
                check_collection_bytes(value, path, limits)?;
            }
            Ok(())
        }
        Value::Object(entries) => {
            limits
                .check_collection_items(entries.len(), None)
                .map_err(|error| Violation::new(path, error.to_string()))?;
            for (key, entry) in entries {
                limits
                    .check_text(key, None)
                    .map_err(|error| Violation::new(path, error.to_string()))?;
                check_value_bounds_inner(entry, &format!("{path}.{key}"), limits, false)?;
            }
            if measure_collection_bytes {
                check_collection_bytes(value, path, limits)?;
            }
            Ok(())
        }
    }
}
