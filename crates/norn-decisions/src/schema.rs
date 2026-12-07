//! The shared exact closed-schema validator.

pub(crate) use norn_expr::schema::Schema;
use norn_ir::{RuntimeObject, RuntimeValue};

pub(crate) fn project_slice_extensions(
    schema: &Schema,
    slice: &mut RuntimeObject,
    is_extension: impl Fn(&str, &str) -> bool,
) {
    let Some(bindings) = schema.properties() else {
        return;
    };
    for (binding, value) in slice {
        if let Some(schema) = bindings.get(binding) {
            project_record(schema, value, |name| is_extension(binding, name));
        }
    }
}

fn project_record(schema: &Schema, value: &mut RuntimeValue, is_extension: impl Fn(&str) -> bool) {
    let schema = match schema {
        Schema::Nullable(inner) => inner,
        schema @ (Schema::Object { .. }
        | Schema::Array(_)
        | Schema::String(_)
        | Schema::Integer
        | Schema::Number
        | Schema::Decimal(_)
        | Schema::Boolean
        | Schema::Null
        | Schema::Json) => schema,
    };
    if let (Some(declared), RuntimeValue::Object(record)) = (schema.properties(), value) {
        record.retain(|name, _| declared.contains_key(name) || !is_extension(name));
    }
}
