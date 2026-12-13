//! Total predicates and scope values over one validated, joined permission row.
use std::collections::BTreeMap;

use norn_core::{Abs, AdmittedCore, Date, EvalExit, ValidatedInputs, Value, eval};
use norn_expr::{Type, Value as Field};
use norn_ir::v2::{core::CoreProgram, ty::CoreType};

#[derive(Clone, Copy)]
pub(super) enum Output {
    Predicate,
    Scope,
}

/// A source text field has no declared length. `ValidatedInputs` checks each
/// concrete string against its program bound before any decision can escape.
/// Unscaled numbers and opaque JSON have no exact scalar contract here.
fn compatible(source: &Type, read: &CoreType) -> bool {
    if let (Type::Optional(field), CoreType::Option { inner }) = (source, read) {
        return compatible(field, inner);
    }
    matches!(
        (source, read),
        (Type::Bool, CoreType::Bool)
            | (Type::Text { .. }, CoreType::Text { .. })
            | (Type::Date, CoreType::Date)
    ) || matches!((source,read),(Type::Integer, CoreType::Int(range)) if range.lo == i64::MIN && range.hi == i64::MAX)
        || matches!((source,read),(Type::Enum {values}, CoreType::Enum {values: allowed}) if values.iter().eq(allowed.iter()))
}

pub(super) fn admit(
    program: &CoreProgram,
    output: Output,
    fields: Option<&BTreeMap<String, Type>>,
) -> Result<AdmittedCore, String> {
    let core = crate::lifecycle_guard::admit_snapshot(program)?;
    if let Some(fields) = fields {
        for (path, ty) in core.read_types() {
            let field = path.property.as_str();
            if !fields
                .get(field)
                .is_some_and(|source| compatible(source, ty))
            {
                return Err(format!(
                    "undeclared, unsupported or mistyped entitlement read self.{field}"
                ));
            }
        }
    }
    match output {
        Output::Predicate if core.range() != &Abs::Bool => {
            Err("entitlement predicate must return Boolean".to_owned())
        }
        Output::Scope if !matches!(core.range(), Abs::Text { .. }) => {
            Err("entitlement scope must return text".to_owned())
        }
        Output::Predicate | Output::Scope => Ok(core),
    }
}

fn evaluate(core: &AdmittedCore, row: &BTreeMap<String, Field>) -> Result<Value, String> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        let field = path.property.as_str();
        let raw = row
            .get(field)
            .ok_or_else(|| format!("missing joined field {field}"))?;
        let inner = if let CoreType::Option { inner } = ty {
            inner.as_ref()
        } else {
            ty
        };
        let value = match raw {
            Field::Null if matches!(ty, CoreType::Option { .. }) => continue,
            Field::Bool(b) => Value::Bool(*b),
            Field::Number(n) => Value::Int(
                n.as_str()
                    .parse()
                    .map_err(|e| format!("invalid integer {field}: {e}"))?,
            ),
            Field::String(s) if matches!(inner, CoreType::Date) => {
                Value::Date(Date::parse(s).ok_or_else(|| format!("invalid date {field}"))?)
            }
            Field::String(s) => Value::Text(s.clone()),
            Field::Null | Field::Array(_) | Field::Object(_) => {
                return Err(format!("invalid entitlement value for {field}"));
            }
        };
        reads.insert(path.clone(), value);
    }
    let inputs = ValidatedInputs::new(core, Vec::new(), reads).map_err(|e| e.to_string())?;
    match eval(core, &inputs).map_err(|e| e.to_string())?.exit {
        EvalExit::Value(value) => Ok(value),
        EvalExit::Trap(site) => Err(format!("entitlement trap at {site:?}")),
        EvalExit::OutOfFuel => Err("entitlement fuel exhausted".to_owned()),
    }
}

pub(super) fn predicate(
    core: &AdmittedCore,
    row: &BTreeMap<String, Field>,
) -> Result<bool, String> {
    let Value::Bool(granted) = evaluate(core, row)? else {
        return Err("expected entitlement predicate".to_owned());
    };
    Ok(granted)
}

pub(super) fn scope(core: &AdmittedCore, row: &BTreeMap<String, Field>) -> Result<String, String> {
    let Value::Text(value) = evaluate(core, row)? else {
        return Err("expected entitlement scope".to_owned());
    };
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn permission_snapshot_checks_source_shape_and_result() -> Result<(), String> {
        let fields = BTreeMap::from([
            ("role_allowed".to_owned(), Type::Bool),
            ("role_unit".to_owned(), Type::text()),
        ]);
        let read = |property: &str, ty: serde_json::Value| {
            serde_json::from_value::<CoreProgram>(json!({"params":[],"body":{"lets":[{"id":0,"ty":ty,"op":{"kind":"read","path":{"alias":"self","property":property}}}],"result":0}})).map_err(|e|e.to_string())
        };
        let guard = read("role_allowed", json!({"kind":"bool"}))?;
        let unit = read("role_unit", json!({"kind":"text","maxBytes":4}))?;
        let decision = admit(&guard, Output::Predicate, Some(&fields))?;
        let attr = admit(&unit, Output::Scope, Some(&fields))?;
        for allowed in [true, false] {
            let row = BTreeMap::from([
                ("role_allowed".to_owned(), Field::Bool(allowed)),
                ("role_unit".to_owned(), Field::String("west".into())),
            ]);
            assert_eq!(predicate(&decision, &row)?, allowed);
            assert_eq!(scope(&attr, &row)?, "west");
        }
        for field in ["role_unknown", "role_unit"] {
            let bad = read(field, json!({"kind":"bool"}))?;
            assert!(admit(&bad, Output::Predicate, Some(&fields)).is_err());
        }
        assert!(admit(&guard, Output::Scope, Some(&fields)).is_err());
        assert!(admit(&unit, Output::Predicate, Some(&fields)).is_err());
        assert!(predicate(&decision, &BTreeMap::new()).is_err());
        let long = BTreeMap::from([("role_unit".to_owned(), Field::String("north".into()))]);
        assert!(scope(&attr, &long).is_err());
        let legacy = json!({"action":"sales.read","when":"true"});
        assert!(serde_json::from_value::<norn_ir::mapping::EntitlementActionMap>(legacy).is_err());
        Ok(())
    }
}
