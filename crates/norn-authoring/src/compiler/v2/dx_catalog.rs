use std::collections::BTreeMap;

use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::model::ObjectDecl;
use super::syntax::{Scope, is_dotted_id};
use crate::compiler::types::CompileError;

pub(super) fn lower(
    scope: &Scope,
    object: &ObjectDecl,
    node: P<Node>,
) -> Result<BTreeMap<String, Value>, CompileError> {
    let members = ["tier", "action", "rows"];
    let catalog = scope.record(node, &members, &members)?;
    let tier = scope.string(catalog.require("tier")?)?;
    let action = scope.string(catalog.require("action")?)?;
    if !matches!(tier, "config" | "master") || !is_dotted_id(action, 2) {
        return Err(invalid(
            node,
            "a catalog needs a config or master tier and qualified upsert action",
        ));
    }
    let mut rows = BTreeMap::new();
    for row in scope.list(catalog.require("rows")?)? {
        let members = ["key", "fields"];
        let entry = scope.record(row, &members, &members)?;
        let key = scope.string(entry.require("key")?)?;
        if key.trim().is_empty() || rows.contains_key(key) {
            return Err(invalid(row, "catalog keys must be nonempty and unique"));
        }
        let mut fields = BTreeMap::new();
        for (name, value, prop) in scope.entries(entry.require("fields")?)? {
            let property = object
                .properties
                .get(name)
                .ok_or_else(|| invalid(prop, format!("unknown catalog field {name}")))?;
            if property.sealed_kernel {
                return Err(invalid(
                    prop,
                    format!(
                        "catalog field {name:?} on {} is maintained by the kernel and cannot be set in a catalog row",
                        object.name.0
                    ),
                ));
            }
            if object
                .naming_series
                .as_ref()
                .is_some_and(|s| s.property.as_str() == name)
            {
                return Err(invalid(prop, "omit the generated naming-series property"));
            }
            fields.insert(name, literal(scope, value, &property.ty)?);
        }
        for id in object.unique.iter().flatten() {
            if fields
                .get(id.as_str())
                .is_none_or(|v| v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty()))
            {
                return Err(invalid(
                    row,
                    format!("missing catalog identity component {}", id.as_str()),
                ));
            }
        }
        rows.insert(
            key.to_owned(),
            json!({"tier":tier,"action":action,"fields":fields}),
        );
    }
    if rows.is_empty() {
        return Err(invalid(node, "a catalog needs at least one row"));
    }
    Ok(rows)
}

fn literal(scope: &Scope, node: P<Node>, ty: &CoreType) -> Result<Value, CompileError> {
    let mismatch = || invalid(node, "catalog literal does not match the property type");
    match ty {
        CoreType::Option { inner } if scope.deref(node).kind() != Kind::NullKeyword => {
            literal(scope, node, inner)
        }
        CoreType::Option { .. } => Ok(Value::Null),
        CoreType::Bool => scope.boolean(node).map(Value::Bool),
        CoreType::Int(range) => {
            let n = scope.integer(node)?;
            (range.lo..=range.hi)
                .contains(&n)
                .then(|| json!(n))
                .ok_or_else(mismatch)
        }
        CoreType::List { elem, max_len } => {
            let items = scope.list(node)?;
            if items.len() > usize::try_from(*max_len).unwrap_or(usize::MAX) {
                return Err(mismatch());
            }
            items
                .into_iter()
                .map(|item| literal(scope, item, elem))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        }
        CoreType::Record { members } => {
            let mut fields = serde_json::Map::new();
            for (name, value, _) in scope.entries(node)? {
                fields.insert(
                    name.to_owned(),
                    literal(scope, value, members.get(name).ok_or_else(mismatch)?)?,
                );
            }
            if fields.len() != members.len() {
                return Err(mismatch());
            }
            Ok(Value::Object(fields))
        }
        CoreType::JsonExt | CoreType::Quantity(_) => Err(mismatch()),
        CoreType::Decimal(spec) => {
            let text = scope.decimal(node)?.0;
            let number: Value = serde_json::from_str(&text).map_err(|_syntax| mismatch())?;
            if super::syntax::decimal_scale(&text) > usize::from(spec.scale)
                || norn_ir::canonical::canonicalize_json(&text).map_err(|_source| mismatch())?
                    != norn_ir::canonical::canonicalize_json(number.to_string())
                        .map_err(|_number| mismatch())?
            {
                return Err(mismatch());
            }
            Ok(number)
        }
        CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Currency
        | CoreType::Date
        | CoreType::Duration => {
            let text = scope.string(node)?;
            if matches!(ty, CoreType::Text { max_bytes } if text.len() > usize::try_from(*max_bytes).unwrap_or(usize::MAX))
                || matches!(ty, CoreType::Enum { values } if !values.contains(text))
            {
                return Err(mismatch());
            }
            Ok(json!(text))
        }
    }
}

fn invalid(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-LITERAL", message, node)
}
