//! Decision value normalization and exact-number bridges to canonical JSON and
//! runtime values.
//!
//! Numbers never pass through `f64` or serde here: every decimal travels in
//! canonical exact decimal form across the [`Value`], canonical JSON, and
//! [`RuntimeValue`] boundaries.

use std::collections::BTreeMap;

use crate::{Number, Value};
use norn_ir::canonical::{JsonValue as CanonicalJson, nfc};
use norn_ir::{Decimal, JsonValue, RuntimeValue};

use super::DecisionError;
use super::core_eval::MAX_VALUE_DEPTH;

fn depth_exceeded() -> DecisionError {
    DecisionError::Engine {
        node_id: String::new(),
        message: format!("value nesting depth exceeds {MAX_VALUE_DEPTH}"),
    }
}

/// NFC-normalizes every string and object key in `value` (bounded by
/// [`MAX_VALUE_DEPTH`]) and refuses objects whose keys collide after
/// normalization.
pub(crate) fn normalize_value(value: &Value) -> Result<Value, DecisionError> {
    normalize_value_at(value, 0)
}

fn normalize_value_at(value: &Value, depth: usize) -> Result<Value, DecisionError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(depth_exceeded());
    }
    let next = depth.saturating_add(1);
    Ok(match value {
        Value::Null => Value::Null,
        Value::Bool(flag) => Value::Bool(*flag),
        Value::Number(number) => Value::Number(number.clone()),
        Value::String(text) => Value::String(nfc(text)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| normalize_value_at(item, next))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Object(entries) => {
            let mut out = BTreeMap::new();
            for (key, item) in entries {
                let normalized = nfc(key);
                if out
                    .insert(normalized.clone(), normalize_value_at(item, next)?)
                    .is_some()
                {
                    return Err(DecisionError::Engine {
                        node_id: String::new(),
                        message: crate::ExprError::KeyCollision { key: normalized }.to_string(),
                    });
                }
            }
            Value::Object(out)
        }
    })
}

fn number(text: &str) -> Result<Number, DecisionError> {
    text.parse::<Number>()
        .map_err(|error| DecisionError::InvalidNumber {
            input: text.to_owned(),
            reason: error.to_string(),
        })
}

/// Converts a canonical (Norn1) JSON value, the kernel's exact-number wire
/// form, to a [`Value`].
///
/// # Errors
///
/// [`DecisionError::InvalidNumber`] when a number is outside the engine's
/// exact decimal range: it is rejected, never rounded; [`DecisionError::Engine`]
/// when container nesting exceeds the depth bound.
pub fn value_from_canonical(value: &CanonicalJson) -> Result<Value, DecisionError> {
    value_from_canonical_at(value, 0)
}

fn value_from_canonical_at(value: &CanonicalJson, depth: usize) -> Result<Value, DecisionError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(depth_exceeded());
    }
    let next = depth.saturating_add(1);
    Ok(match value {
        CanonicalJson::Null => Value::Null,
        CanonicalJson::Bool(flag) => Value::Bool(*flag),
        CanonicalJson::Number(text) => Value::Number(number(text)?),
        CanonicalJson::String(text) => Value::String(text.clone()),
        CanonicalJson::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| value_from_canonical_at(item, next))
                .collect::<Result<_, _>>()?,
        ),
        CanonicalJson::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| Ok((key.clone(), value_from_canonical_at(item, next)?)))
                .collect::<Result<BTreeMap<_, _>, DecisionError>>()?,
        ),
    })
}

enum CanonicalFrame<'a> {
    Array {
        iter: std::slice::Iter<'a, Value>,
        out: Vec<CanonicalJson>,
    },
    Object {
        iter: std::collections::btree_map::Iter<'a, String, Value>,
        current_key: String,
        out: BTreeMap<String, CanonicalJson>,
    },
}

/// Converts a [`Value`] to canonical (Norn1) JSON, keeping every number's
/// exact decimal text.
#[must_use]
pub fn value_to_canonical(value: &Value) -> CanonicalJson {
    let mut frames: Vec<CanonicalFrame<'_>> = Vec::new();
    let mut current = value;
    loop {
        let mut built = match current {
            Value::Null => CanonicalJson::Null,
            Value::Bool(flag) => CanonicalJson::Bool(*flag),
            Value::Number(number) => CanonicalJson::Number(number.as_str().to_owned()),
            Value::String(text) => CanonicalJson::String(text.clone()),
            Value::Array(items) => {
                let mut iter = items.iter();
                if let Some(first) = iter.next() {
                    frames.push(CanonicalFrame::Array {
                        iter,
                        out: Vec::with_capacity(items.len()),
                    });
                    current = first;
                    continue;
                }
                CanonicalJson::Array(Vec::new())
            }
            Value::Object(entries) => {
                let mut iter = entries.iter();
                if let Some((first_key, first_val)) = iter.next() {
                    frames.push(CanonicalFrame::Object {
                        iter,
                        current_key: first_key.clone(),
                        out: BTreeMap::new(),
                    });
                    current = first_val;
                    continue;
                }
                CanonicalJson::Object(BTreeMap::new())
            }
        };
        loop {
            let Some(frame) = frames.pop() else {
                return built;
            };
            match frame {
                CanonicalFrame::Array { mut iter, mut out } => {
                    out.push(built);
                    if let Some(next) = iter.next() {
                        frames.push(CanonicalFrame::Array { iter, out });
                        current = next;
                        break;
                    }
                    built = CanonicalJson::Array(out);
                }
                CanonicalFrame::Object {
                    mut iter,
                    current_key,
                    mut out,
                } => {
                    out.insert(current_key, built);
                    if let Some((next_key, next_val)) = iter.next() {
                        frames.push(CanonicalFrame::Object {
                            iter,
                            current_key: next_key.clone(),
                            out,
                        });
                        current = next_val;
                        break;
                    }
                    built = CanonicalJson::Object(out);
                }
            }
        }
    }
}

/// Converts a decision output value to an exact runtime value for the
/// canonical [`norn_ir::DecisionOutput`]: every decimal is carried
/// exactly; nothing is narrowed to `f64`.
///
/// # Errors
///
/// [`DecisionError::InvalidNumber`] if a number is outside the runtime decimal
/// range (the same range as the engine's, so this does not happen for an
/// engine value); [`DecisionError::Engine`] when container nesting exceeds the
/// depth bound.
pub fn value_to_runtime(value: &Value) -> Result<RuntimeValue, DecisionError> {
    value_to_runtime_at(value, 0)
}

fn value_to_runtime_at(value: &Value, depth: usize) -> Result<RuntimeValue, DecisionError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(depth_exceeded());
    }
    let next = depth.saturating_add(1);
    Ok(match value {
        Value::Null => RuntimeValue::Null,
        Value::Bool(flag) => RuntimeValue::Bool(*flag),
        Value::Number(number) => {
            let decimal =
                Decimal::parse(number.as_str()).map_err(|error| DecisionError::InvalidNumber {
                    input: number.as_str().to_owned(),
                    reason: error.to_string(),
                })?;
            RuntimeValue::Number(decimal)
        }
        Value::String(text) => RuntimeValue::String(text.clone()),
        Value::Array(items) => RuntimeValue::Array(
            items
                .iter()
                .map(|item| value_to_runtime_at(item, next))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(entries) => RuntimeValue::Object(
            entries
                .iter()
                .map(|(key, item)| Ok((key.clone(), value_to_runtime_at(item, next)?)))
                .collect::<Result<BTreeMap<_, _>, DecisionError>>()?,
        ),
    })
}

/// Converts an exact runtime value to a Norn value (a slice, an event, or an
/// exact output default), exactly.
///
/// # Errors
///
/// [`DecisionError::InvalidNumber`] if a number is outside the engine's range;
/// [`DecisionError::Engine`] when container nesting exceeds the depth bound.
pub fn value_from_runtime(value: &RuntimeValue) -> Result<Value, DecisionError> {
    Value::from_runtime_bounded(value, MAX_VALUE_DEPTH).map_err(|error| {
        if let crate::ExprError::InvalidNumber { input, reason } = error {
            return DecisionError::InvalidNumber { input, reason };
        }
        DecisionError::Engine {
            node_id: String::new(),
            message: error.to_string(),
        }
    })
}

/// Converts an IR JSON value (an output default) to a [`Value`].
///
/// IR JSON carries numbers as `f64`, which cannot recover an authored decimal
/// in general (`10000000000000001` and `1.00000000000000001` both decode to a
/// different value), so a numeric default is refused here; admission takes it
/// from the artifact's source text instead
/// ([`super::AdmittedDecision::admit_with_defaults`]). Every other JSON value
/// converts exactly.
pub(crate) fn value_from_ir(value: &JsonValue) -> Result<Value, DecisionError> {
    value_from_ir_at(value, 0)
}

fn value_from_ir_at(value: &JsonValue, depth: usize) -> Result<Value, DecisionError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(depth_exceeded());
    }
    let next = depth.saturating_add(1);
    Ok(match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(flag) => Value::Bool(*flag),
        JsonValue::Number(float) => {
            return Err(DecisionError::InvalidNumber {
                input: float.to_string(),
                reason: "numeric output defaults are not admitted: IR JSON carries numbers as f64, so the authored decimal is not recoverable".to_owned(),
            });
        }
        JsonValue::String(text) => Value::String(text.clone()),
        JsonValue::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| value_from_ir_at(item, next))
                .collect::<Result<_, _>>()?,
        ),
        JsonValue::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| Ok((key.clone(), value_from_ir_at(item, next)?)))
                .collect::<Result<BTreeMap<_, _>, DecisionError>>()?,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::{normalize_value, value_from_canonical, value_to_canonical};
    use crate::Value;

    #[test]
    fn normalize_value_nfc_and_collision_refusal() {
        crate::check_property(["", "a", "é"], |suffix| {
            let nfc = format!("\u{e9}{suffix}");
            let nfd = format!("e\u{301}{suffix}");
            let norm = normalize_value(&Value::object([(nfd.as_str(), Value::from(nfd.as_str()))]))
                .expect("nfc");
            assert_eq!(
                norm,
                Value::object([(nfc.as_str(), Value::from(nfc.as_str()))])
            );
            assert!(
                normalize_value(&Value::object([
                    (nfc.as_str(), Value::from(1)),
                    (nfd.as_str(), Value::from(2)),
                ]))
                .is_err()
            );
            assert_eq!(
                value_from_canonical(&value_to_canonical(&norm)).expect("rt"),
                norm
            );
        });
    }
}
