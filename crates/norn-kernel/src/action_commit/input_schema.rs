//! Parse and validate the schema shared by input normalization and derivation.

use norn_expr::{Value as ExprValue, schema::Schema};
use norn_ir::{ActionRoot, RuntimeValue};

use crate::cell_host::JsonObject;

use super::types::ActionRefusal;

pub(super) fn parse_input_schema<X>(action: &ActionRoot) -> Result<Schema, ActionRefusal<X>> {
    Schema::parse_action(
        &norn_ir::JsonValue::Object(action.input_schema.clone()),
        "$input",
    )
    .map_err(|violation| ActionRefusal::InvalidInput {
        field: violation.path,
    })
}

fn input_value<X>(input: &JsonObject) -> Result<ExprValue, ActionRefusal<X>> {
    ExprValue::try_from(&RuntimeValue::Object(input.clone())).map_err(|_conversion| {
        ActionRefusal::InvalidInput {
            field: "$input".to_owned(),
        }
    })
}

fn check_input_value<X>(schema: &Schema, value: &ExprValue) -> Result<(), ActionRefusal<X>> {
    schema
        .check(value, "$input")
        .map_err(|violation| ActionRefusal::InvalidInput {
            field: violation.path,
        })
}

/// Checks the action input against the closed schema admitted on its action
/// artifact, including when a caller has yet to prepare the action.
pub(super) fn validate_action_input<X>(
    action: &ActionRoot,
    input: &JsonObject,
) -> Result<(), ActionRefusal<X>> {
    let value = input_value(input)?;
    check_input_value(&parse_input_schema(action)?, &value)
}

pub(super) fn validate_parsed_input<X>(
    schema: &Schema,
    input: &JsonObject,
) -> Result<(), ActionRefusal<X>> {
    check_input_value(schema, &input_value(input)?)
}
