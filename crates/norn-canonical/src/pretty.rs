use serde::Serialize;

use crate::{CanonicalJsonError, JsonValue, parse_json_tokens, serialize_json_verbatim};

#[doc = " The two-space, sorted-key, newline-terminated text of `value`, with"]
#[doc = " strings and number tokens exactly as parsed: the one writer for committed"]
#[doc = " generated JSON, so the same value always has the same bytes."]
#[must_use]
pub fn canonical_json_pretty(value: &JsonValue) -> String {
    let mut output = String::new();
    write(value, 0, &mut output);
    output.push('\n');
    output
}

#[doc = " [`canonical_json_pretty`] of a typed value, independent of the Serde map"]
#[doc = " backend."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns serialization errors or the validation errors of"]
#[doc = " [`parse_json_tokens`]."]
pub fn canonical_json_pretty_of<T: Serialize + ?Sized>(
    value: &T,
) -> Result<String, CanonicalJsonError> {
    let bytes = serialize_json_verbatim(value)?;
    Ok(canonical_json_pretty(&parse_json_tokens(&bytes)?))
}

fn indent(output: &mut String, depth: usize) {
    output.push('\n');
    for _ in 0..depth {
        output.push_str("  ");
    }
}

fn write(value: &JsonValue, depth: usize, output: &mut String) {
    let inner = depth.saturating_add(1);
    match value {
        JsonValue::Null => output.push_str("null"),
        JsonValue::Bool(flag) => output.push_str(if *flag { "true" } else { "false" }),
        JsonValue::Number(token) => output.push_str(token),
        JsonValue::String(text) => crate::write_string_raw(text, output),
        JsonValue::Array(items) if items.is_empty() => output.push_str("[]"),
        JsonValue::Object(members) if members.is_empty() => output.push_str("{}"),
        JsonValue::Array(items) => {
            output.push('[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                indent(output, inner);
                write(item, inner, output);
            }
            indent(output, depth);
            output.push(']');
        }
        JsonValue::Object(members) => {
            output.push('{');
            for (index, (key, item)) in members.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                indent(output, inner);
                crate::write_string_raw(key, output);
                output.push_str(": ");
                write(item, inner, output);
            }
            indent(output, depth);
            output.push('}');
        }
    }
}
