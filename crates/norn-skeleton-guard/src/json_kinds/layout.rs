use norn_canonical::{JsonValue, canonicalize_json, parse_json_tokens, write_canonical_string};

pub(super) fn stable(bytes: &[u8]) -> Result<bool, String> {
    let tree = parse_json_tokens(bytes).map_err(|err| err.to_string())?;
    let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if canonicalize_json(bytes).is_ok_and(|norn1| norn1 == body) {
        return Ok(true);
    }
    let mut out = String::with_capacity(bytes.len());
    pretty(&tree, 0, &mut out);
    out.push('\n');
    Ok(out.as_bytes() == bytes)
}

fn indent(out: &mut String, depth: usize) {
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn pretty(value: &JsonValue, depth: usize, out: &mut String) {
    let inner = depth.saturating_add(1);
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsonValue::Number(token) => out.push_str(token),
        JsonValue::String(text) => write_canonical_string(text, out),
        JsonValue::Array(items) if items.is_empty() => out.push_str("[]"),
        JsonValue::Object(members) if members.is_empty() => out.push_str("{}"),
        JsonValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    out.push(',');
                }
                indent(out, inner);
                pretty(item, inner, out);
            }
            indent(out, depth);
            out.push(']');
        }
        JsonValue::Object(members) => {
            out.push('{');
            for (index, (key, item)) in members.iter().enumerate() {
                if index != 0 {
                    out.push(',');
                }
                indent(out, inner);
                write_canonical_string(key, out);
                out.push_str(": ");
                pretty(item, inner, out);
            }
            indent(out, depth);
            out.push('}');
        }
    }
}
