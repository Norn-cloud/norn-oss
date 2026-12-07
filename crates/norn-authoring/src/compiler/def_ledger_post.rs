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
    for (index, binding) in parameters.values_mut().enumerate() {
        if !matches!(
            input_schema.properties.get(&binding.field),
            Some(ValueSchema::Number {
                norn_type: Some(_),
                ..
            })
        ) {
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
            .map_err(|error| CompileError::new("NORN-FLOW-LITERAL", error.to_string(), node))?;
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

/// Emits the canonical integer text, or the empty string that the posting
/// boundary refuses when fractional digits exceed the scale. Format the
/// digits as text to preserve the ledger's wider i128 range.
fn decimal_to_unscaled(field: &str, scale: usize) -> String {
    let amount = format!("input[{}]", Value::String(field.to_owned()));
    let zeros = "0".repeat(scale);
    let decimal = format!("string(trunc({amount}, 28))");
    let digits = format!(
        "string(trunc({amount})) + take((tokens({decimal}, 'alnum', 2, 29)[1] ?? '') + '{zeros}', {scale})"
    );
    format!(
        "{decimal} != string(trunc(trunc({amount}, {scale}), 28)) ? '' : \
         (startsWith({decimal}, '-') ? '-' : '') + (extract({digits}, '^-?0*([0-9]+)$')[1] ?? '')"
    )
}
