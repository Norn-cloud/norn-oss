#![doc = " Minimal helper retained for `red_team::sod::v2_creators`."]

use std::collections::BTreeSet;

use super::{json_usize, v2_json_array, v2_json_get, v2_json_str};

pub(super) fn v2_rule_used_params(rule: &norn_ir::JsonValue) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(program) = v2_json_get(rule, "program") {
        let param_names: Vec<&str> = v2_json_array(program, "params")
            .iter()
            .map(|param| v2_json_str(param, "name").unwrap_or_default())
            .collect();
        let mut stack = vec![program];
        while let Some(node) = stack.pop() {
            match node {
                norn_ir::JsonValue::Object(map) => {
                    if v2_json_str(node, "kind") == Some("param")
                        && let Some(idx) = v2_json_get(node, "param").and_then(json_usize)
                        && let Some(&name) = param_names.get(idx)
                        && !name.is_empty()
                    {
                        out.insert(name.to_owned());
                    }
                    stack.extend(map.values());
                }
                norn_ir::JsonValue::Array(items) => stack.extend(items),
                norn_ir::JsonValue::Null
                | norn_ir::JsonValue::Bool(_)
                | norn_ir::JsonValue::Number(_)
                | norn_ir::JsonValue::String(_) => {}
            }
        }
    }
    out
}
