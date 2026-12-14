//! Unconstrained caller-write report for `RED-TEAM-1`.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionEffectProgram, ActionRoot, JsonValue, LawResponse, PropertyType};

use crate::law_honesty::{LawEnforcementStatus, classify_law};

use super::{
    RedTeamIndex, TypeInfo, UnconstrainedWriteFinding, action_v2_decl, json_usize, v2_json_array,
    v2_json_get, v2_json_str,
};

fn walk_json_objects<'a>(root: &'a JsonValue, mut visit: impl FnMut(&'a JsonValue)) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node {
            JsonValue::Object(map) => {
                visit(node);
                stack.extend(map.values());
            }
            JsonValue::Array(items) => stack.extend(items),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
        }
    }
}

fn collect_v2_rule_governed_fields(rule: &JsonValue, ty: &str, out: &mut BTreeSet<String>) {
    let aliases: BTreeSet<&str> = v2_json_array(rule, "slice")
        .iter()
        .filter(|e| {
            v2_json_str(e, "objectType") == Some(ty)
                || v2_json_str(e, "key") == Some("triggerObject")
        })
        .filter_map(|e| v2_json_str(e, "name"))
        .collect();
    if let Some(program) = v2_json_get(rule, "program") {
        walk_json_objects(program, |node| {
            if matches!(v2_json_str(node, "kind"), Some("read" | "exists"))
                && let Some(path) = v2_json_get(node, "path")
                && v2_json_array(path, "hops").is_empty()
                && let Some(prop) = v2_json_str(path, "property")
                && (aliases.is_empty()
                    || v2_json_str(path, "alias").is_some_and(|a| BTreeSet::contains(&aliases, a)))
            {
                out.insert(prop.to_owned());
            }
        });
    }
}

pub(super) fn v2_rule_used_params(rule: &JsonValue) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(program) = v2_json_get(rule, "program") {
        let names: Vec<&str> = v2_json_array(program, "params")
            .iter()
            .map(|p| v2_json_str(p, "name").unwrap_or_default())
            .collect();
        walk_json_objects(program, |node| {
            if v2_json_str(node, "kind") == Some("param")
                && let Some(idx) = v2_json_get(node, "param").and_then(json_usize)
                && let Some(&name) = names.get(idx)
                && !name.is_empty()
            {
                out.insert(name.to_owned());
            }
        });
        return out;
    }
    if let Some(params) = v2_json_get(rule, "params").and_then(JsonValue::as_object) {
        out.extend(params.keys().cloned());
    }
    out
}

fn collect_governed_properties<'a>(
    index: &RedTeamIndex<'a>,
) -> BTreeMap<&'a str, BTreeSet<String>> {
    let set = index.set;
    let mut by_subj = BTreeMap::<String, BTreeSet<String>>::new();
    for (name, invs) in set
        .object_types
        .iter()
        .map(|(n, d)| (n, &d.invariants))
        .chain(set.interfaces.iter().map(|(n, d)| (n, &d.invariants)))
    {
        let entry = by_subj.entry(name.clone()).or_default();
        for inv in invs {
            entry.extend(
                inv.rule
                    .program
                    .read_paths()
                    .into_iter()
                    .filter(|p| p.alias == "self" && p.hops.is_empty())
                    .map(|p| p.property.0),
            );
        }
    }
    for (aid, law) in &set.laws {
        if classify_law(aid, law).enforcement != LawEnforcementStatus::Enforced {
            continue;
        }
        let entry = by_subj.entry(law.subject.clone()).or_default();
        if let Some(cond) = &law.condition {
            entry.extend(crate::law_core::direct_self_fields(cond));
        }
        if let LawResponse::Predicate { expression } = &law.response {
            entry.extend(crate::law_core::direct_self_fields(expression));
        }
    }
    for (ty, ext) in &set.entity_v2_extensions {
        let entry = by_subj.entry(ty.clone()).or_default();
        let obj_invs =
            v2_json_get(ext, "object").map_or_default(|o| v2_json_array(o, "invariants"));
        for rule in obj_invs
            .iter()
            .chain(v2_json_array(ext, "invariants"))
            .chain(v2_json_array(ext, "laws"))
        {
            collect_v2_rule_governed_fields(rule, ty, entry);
        }
        for ledger in v2_json_array(ext, "ledgers") {
            if v2_json_str(ledger, "objectType").is_none_or(|ot| ot == ty)
                && let Some(prop) = v2_json_str(ledger, "property")
            {
                entry.insert(prop.to_owned());
            }
            if let Some(law) = v2_json_get(ledger, "law") {
                collect_v2_rule_governed_fields(law, ty, entry);
            }
        }
        for ov in v2_json_array(ext, "noOverlap") {
            if v2_json_str(ov, "objectType").is_none_or(|ot| ot == ty) {
                for key in ["start", "end"] {
                    if let Some(prop) = v2_json_str(ov, key) {
                        entry.insert(prop.to_owned());
                    }
                }
            }
        }
    }
    index
        .types
        .iter()
        .map(|(&ty, info)| {
            let mut combined = BTreeSet::new();
            for &s in &info.subjects {
                if let Some(fields) = by_subj.get(s) {
                    combined.extend(fields.iter().cloned());
                }
            }
            (ty, combined)
        })
        .collect()
}

fn is_inherently_bounded(prop_type: &PropertyType, schema: &JsonValue) -> bool {
    let bool_schema = |ty: &JsonValue| {
        ty.as_string() == Some("boolean")
            || ty.as_array().is_some_and(|items| {
                items.iter().any(|i| i.as_string() == Some("boolean"))
                    && items
                        .iter()
                        .all(|i| matches!(i.as_string(), Some("boolean" | "null")))
            })
    };
    matches!(prop_type, PropertyType::Boolean {})
        || matches!(prop_type, PropertyType::Enum { values } if values.len() <= 1)
        || schema.as_object().is_some_and(|obj| {
            obj.get("const").is_some()
                || obj.get("type").is_some_and(bool_schema)
                || obj
                    .get("enum")
                    .and_then(JsonValue::as_array)
                    .is_some_and(|vals| vals.len() <= 1)
        })
}

fn is_unconstrained(
    info: &TypeInfo<'_>,
    field: &str,
    schema: &JsonValue,
    governed: Option<&BTreeSet<String>>,
) -> bool {
    let Some(&prop) = info.prop_by_id.get(field) else {
        return false;
    };
    !(is_inherently_bounded(&prop.property_type, schema)
        || prop.protected
        || BTreeSet::contains(&info.protected_props, field)
        || prop.computed.is_some()
        || BTreeSet::contains(&info.key_props, field)
        || info.lc_by_prop.contains_key(field)
        || governed.is_some_and(|g| BTreeSet::contains(g, field)))
}

fn input_precondition_reads(action: &ActionRoot) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for pre in &action.preconditions {
        out.extend(norn_expr::program_reads(pre, "input").fields);
    }
    out
}

fn v2_sys_params(decl: &JsonValue) -> BTreeSet<&str> {
    match v2_json_get(decl, "systemParams") {
        Some(JsonValue::Object(map)) => map.keys().map(String::as_str).collect(),
        Some(JsonValue::Array(items)) => items.iter().filter_map(JsonValue::as_string).collect(),
        Some(
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_),
        )
        | None => BTreeSet::new(),
    }
}

fn push_finding(out: &mut Vec<UnconstrainedWriteFinding>, aid: &str, ot: &str, prop: &str) {
    out.push(UnconstrainedWriteFinding {
        action_id: aid.to_owned(),
        object_type: ot.to_owned(),
        property: prop.to_owned(),
    });
}

fn collect_v2_unconstrained(
    index: &RedTeamIndex<'_>,
    action: &ActionRoot,
    decl: &JsonValue,
    governed_props: &BTreeMap<&str, BTreeSet<String>>,
    out: &mut Vec<UnconstrainedWriteFinding>,
) {
    let mut checked = input_precondition_reads(action);
    for guard in v2_json_array(decl, "preconditions") {
        if let Some(rule) = v2_json_get(guard, "rule") {
            checked.extend(v2_rule_used_params(rule));
        } else if let Some(program) = crate::core_expr::decode_core_program(guard) {
            checked.extend(norn_expr::program_reads(&program, "input").fields);
        }
    }
    let top = action
        .input_schema
        .get("properties")
        .and_then(JsonValue::as_object);
    let input_props = top
        .and_then(|p| p.get("input"))
        .and_then(|i| v2_json_get(i, "properties"))
        .and_then(JsonValue::as_object)
        .or(top);
    let sys_params = v2_sys_params(decl);
    let null = JsonValue::Null;

    for w in v2_json_array(decl, "writes") {
        let (Some(ot), Some(prop)) = (v2_json_str(w, "objectType"), v2_json_str(w, "property"))
        else {
            continue;
        };
        let Some(info) = index.types.get(ot) else {
            continue;
        };
        let keys: Vec<String> = if let Some(rule) = v2_json_get(w, "rule") {
            v2_rule_used_params(rule)
                .into_iter()
                .filter(|p| {
                    !p.starts_with("__norn_")
                        && !BTreeSet::contains(&sys_params, p.as_str())
                        && !BTreeSet::contains(&checked, p)
                })
                .collect()
        } else if prop.starts_with("__norn_")
            || BTreeSet::contains(&sys_params, prop)
            || BTreeSet::contains(&checked, prop)
        {
            continue;
        } else {
            vec![prop.to_owned()]
        };
        for key in &keys {
            let schema = input_props
                .and_then(|p| p.get(key.as_str()).or_else(|| p.get(prop)))
                .unwrap_or(&null);
            if is_unconstrained(info, prop, schema, governed_props.get(ot)) {
                push_finding(out, &action.action_id, ot, prop);
                break;
            }
        }
    }
    for rows in v2_json_array(decl, "ownedRows") {
        let (Some(ct), Some(input_name)) =
            (v2_json_str(rows, "childType"), v2_json_str(rows, "input"))
        else {
            continue;
        };
        if BTreeSet::contains(&checked, input_name) {
            continue;
        }
        let Some(info) = index.types.get(ct) else {
            continue;
        };
        let Some(item_props) = input_props
            .and_then(|p| p.get(input_name))
            .and_then(|s| v2_json_get(s, "items"))
            .and_then(|i| v2_json_get(i, "properties"))
            .and_then(JsonValue::as_object)
        else {
            continue;
        };
        for (field, schema) in item_props {
            if is_unconstrained(info, field, schema, governed_props.get(ct)) {
                push_finding(out, &action.action_id, ct, field);
            }
        }
    }
}

pub(super) fn collect_unconstrained_writes(
    index: &RedTeamIndex<'_>,
) -> Vec<UnconstrainedWriteFinding> {
    let governed_props = collect_governed_properties(index);
    let mut out = Vec::new();
    for action in &index.set.actions {
        if action.effect_program.is_none()
            && let Some(decl) = action_v2_decl(action)
        {
            collect_v2_unconstrained(index, action, decl, &governed_props, &mut out);
            continue;
        }
        let Some(ActionEffectProgram::UpsertInputObject { object_kind, .. }) =
            &action.effect_program
        else {
            continue;
        };
        let (Some(info), Some(props)) = (
            index.types.get(object_kind.as_str()),
            action
                .input_schema
                .get("properties")
                .and_then(JsonValue::as_object),
        ) else {
            continue;
        };
        let derived: BTreeSet<&str> = action.derive.iter().map(|d| d.field.as_str()).collect();
        let links: BTreeSet<&str> = action
            .create_links
            .iter()
            .map(|l| l.target_id_field.as_str())
            .collect();
        let checked = input_precondition_reads(action);
        let governed = governed_props.get(object_kind.as_str());
        for (field, schema) in props {
            if !BTreeSet::contains(&links, field.as_str())
                && !BTreeSet::contains(&derived, field.as_str())
                && !BTreeSet::contains(&checked, field.as_str())
                && is_unconstrained(info, field, schema, governed)
            {
                push_finding(&mut out, &action.action_id, object_kind, field);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}
