//! Lower decimal posting bindings to the existing derived string inputs.

use std::collections::BTreeMap;

use norn_ir::ActionQuantityParameter;
use serde_json::{Map, Value, json};
use tsrs_ast::Node;
use tsrs_core::P;

use super::types::CompileError;
use super::value_schema::{ObjectSchema, ValueSchema};

pub(super) fn lower_decimal_parameters(
    parameters: &mut BTreeMap<String, ActionQuantityParameter>,
    input_schema: &ObjectSchema,
    payload: &mut Map<String, Value>,
    node: P<Node>,
) -> Result<(), CompileError> {
    let mut extended_schema = None;
    let max_scale = usize::from(norn_ir::quantity_ledger::MAX_LEDGER_SCALE);
    for (index, (param_name, binding)) in parameters.iter_mut().enumerate() {
        if !is_decimal_binding(input_schema, payload, param_name, &binding.field, node)? {
            continue;
        }
        let schema = extended_schema.get_or_insert_with(|| input_schema.clone());
        let field = format!("$nornLedgerAmount{index}");
        if schema.properties.contains_key(&field) {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                format!("input field {field:?} is reserved for a decimal posting binding"),
                node,
            ));
        }
        let scale = usize::try_from(binding.scale.0)
            .ok()
            .filter(|scale| *scale <= max_scale)
            .ok_or_else(|| {
                CompileError::new(
                    "NORN-FLOW-LITERAL",
                    format!(
                        "quantityEffect parameter {param_name:?} scale must be an integer from 0 to {max_scale}"
                    ),
                    node,
                )
            })?;
        let expression = decimal_to_unscaled(&binding.field, scale);
        schema.properties.insert(field.clone(), ValueSchema::text());
        schema.property_order.push(field.clone());
        let Some(derive) = payload
            .entry("derive")
            .or_insert_with(|| json!([]))
            .as_array_mut()
        else {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "expected action derivations",
                node,
            ));
        };
        derive.push(json!({ "field": field, "expression": expression, "inputRequired": false }));
        binding.field = field;
    }
    if let Some(schema) = extended_schema {
        payload.insert("inputSchema".to_owned(), schema.to_json());
    }
    Ok(())
}

/// Returns `true` when `field` is a non-null required (or already derived)
/// exact decimal input that should be lowered to a canonical unscaled string.
fn is_decimal_binding(
    input_schema: &ObjectSchema,
    payload: &Map<String, Value>,
    param_name: &str,
    field: &str,
    node: P<Node>,
) -> Result<bool, CompileError> {
    match input_schema.properties.get(field) {
        Some(ValueSchema::Number {
            norn_type: Some(_), ..
        }) => {}
        Some(ValueSchema::Nullable(inner))
            if matches!(
                inner.as_ref(),
                ValueSchema::Number {
                    norn_type: Some(_),
                    ..
                }
            ) =>
        {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                format!(
                    "decimal quantityEffect parameter {param_name:?} cannot bind nullable input field {field:?}"
                ),
                node,
            ));
        }
        Some(
            ValueSchema::String { .. }
            | ValueSchema::Integer { .. }
            | ValueSchema::Number {
                norn_type: None, ..
            }
            | ValueSchema::Boolean { .. }
            | ValueSchema::Null { .. }
            | ValueSchema::Array { .. }
            | ValueSchema::Object(_)
            | ValueSchema::Nullable(_)
            | ValueSchema::JsonValue { .. },
        )
        | None => return Ok(false),
    }
    let is_required = input_schema
        .required
        .iter()
        .any(|name| name.as_str() == field);
    let is_derived = payload
        .get("derive")
        .and_then(Value::as_array)
        .is_some_and(|steps| {
            steps
                .iter()
                .any(|step| step.get("field").and_then(Value::as_str) == Some(field))
        });
    if !is_required && !is_derived {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            format!(
                "decimal quantityEffect parameter {param_name:?} must bind a required or derived decimal field {field:?}"
            ),
            node,
        ));
    }
    Ok(true)
}

/// Emits the canonical integer text, or the empty string that the posting
/// boundary refuses when fractional digits exceed the scale. Format the
/// digits as text to preserve the ledger's wider i128 range.
pub(super) fn decimal_to_unscaled(field: &str, scale: usize) -> String {
    let amount = format!("input[{}]", Value::String(field.to_owned()));
    let decimal = format!("string(trunc({amount}, 28))");
    if scale == 0 {
        let whole = format!("string(trunc({amount}))");
        return format!("{decimal} != {whole} ? '' : {whole}");
    }
    let zeros = "0".repeat(scale);
    let digits = format!(
        "string(trunc({amount})) + take((tokens({decimal}, 'alnum', 2, 29)[1] ?? '') + '{zeros}', {scale})"
    );
    format!(
        "{decimal} != string(trunc(trunc({amount}, {scale}), 28)) ? '' : \
         (startsWith({decimal}, '-') ? '-' : '') + (extract({digits}, '^-?0*([0-9]+)$')[1] ?? '')"
    )
}
