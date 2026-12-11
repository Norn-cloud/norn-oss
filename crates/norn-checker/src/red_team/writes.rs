//! Unconstrained caller-write report for `RED-TEAM-1`.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionEffectProgram, LawResponse, PropertyType};

use crate::law_honesty::{LawEnforcementStatus, classify_law};

use super::{
    ExtractedSet, UnconstrainedWriteFinding, action_v2_decl, effective_object_key_props,
    effective_object_lifecycles, effective_object_properties, effective_protected_props,
    json_usize, type_governed_subjects, v2_json_array, v2_json_get, v2_json_str,
};

fn collect_v2_rule_governed_fields(
    rule: &norn_ir::JsonValue,
    type_name: &str,
    out: &mut BTreeSet<String>,
) {
    let aliases: BTreeSet<&str> = v2_json_array(rule, "slice")
        .iter()
        .filter(|entry| {
            v2_json_str(entry, "objectType") == Some(type_name)
                || v2_json_str(entry, "key") == Some("triggerObject")
        })
        .filter_map(|entry| v2_json_str(entry, "name"))
        .collect();
    if let Some(program) = v2_json_get(rule, "program") {
        let mut stack = vec![program];
        while let Some(node) = stack.pop() {
            match node {
                norn_ir::JsonValue::Object(map) => {
                    if matches!(v2_json_str(node, "kind"), Some("read" | "exists"))
                        && let Some(path) = v2_json_get(node, "path")
                        && v2_json_array(path, "hops").is_empty()
                        && let Some(prop) = v2_json_str(path, "property")
                        && (aliases.is_empty()
                            || v2_json_str(path, "alias")
                                .is_some_and(|a| BTreeSet::contains(&aliases, a)))
                    {
                        out.insert(prop.to_owned());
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
    if let Some(body) = v2_json_str(rule, "body") {
        if let Ok(reads) = norn_expr::expression_reads(body, "self") {
            out.extend(reads.fields);
        }
        if let Ok(paths) = norn_expr::expression_read_paths(body, "slice") {
            for path in paths {
                if let [alias, prop] = path.as_slice()
                    && (aliases.is_empty() || BTreeSet::contains(&aliases, alias.as_str()))
                {
                    out.insert(prop.clone());
                }
            }
        }
    }
}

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
        return out;
    }
    if let Some(params) = v2_json_get(rule, "params").and_then(norn_ir::JsonValue::as_object) {
        out.extend(params.keys().cloned());
    }
    out
}

fn collect_governed_properties(set: &ExtractedSet) -> BTreeMap<String, BTreeSet<String>> {
    let mut by_subject = BTreeMap::<String, BTreeSet<String>>::new();
    for (type_name, ty) in &set.object_types {
        let entry = by_subject.entry(type_name.clone()).or_default();
        for inv in &ty.invariants {
            if let Ok(reads) = norn_expr::expression_reads(inv.expression.as_str(), "self") {
                entry.extend(reads.fields);
            }
        }
    }
    for (iface_name, iface) in &set.interfaces {
        let entry = by_subject.entry(iface_name.clone()).or_default();
        for inv in &iface.invariants {
            if let Ok(reads) = norn_expr::expression_reads(inv.expression.as_str(), "self") {
                entry.extend(reads.fields);
            }
        }
    }
    for (artifact_id, law) in &set.laws {
        if classify_law(artifact_id, law).enforcement != LawEnforcementStatus::Enforced {
            continue;
        }
        let entry = by_subject.entry(law.subject.clone()).or_default();
        if let Some(cond) = &law.condition
            && let Ok(reads) = norn_expr::expression_reads(cond.as_str(), "self")
        {
            entry.extend(reads.fields);
        }
        if let LawResponse::Predicate { expression } = &law.response
            && let Ok(reads) = norn_expr::expression_reads(expression.as_str(), "self")
        {
            entry.extend(reads.fields);
        }
    }
    for (type_name, ext) in &set.entity_v2_extensions {
        let entry = by_subject.entry(type_name.clone()).or_default();
        let obj = v2_json_get(ext, "object");
        let obj_invariants = obj.map_or_default(|o| v2_json_array(o, "invariants"));
        for rule in obj_invariants
            .iter()
            .chain(v2_json_array(ext, "invariants"))
            .chain(v2_json_array(ext, "laws"))
        {
            collect_v2_rule_governed_fields(rule, type_name, entry);
        }
        for ledger in v2_json_array(ext, "ledgers") {
            if v2_json_str(ledger, "objectType").is_none_or(|ot| ot == type_name)
                && let Some(prop) = v2_json_str(ledger, "property")
            {
                entry.insert(prop.to_owned());
            }
            if let Some(law) = v2_json_get(ledger, "law") {
                collect_v2_rule_governed_fields(law, type_name, entry);
            }
        }
        for overlap in v2_json_array(ext, "noOverlap") {
            if v2_json_str(overlap, "objectType").is_none_or(|ot| ot == type_name) {
                for key in ["start", "end"] {
                    if let Some(prop) = v2_json_str(overlap, key) {
                        entry.insert(prop.to_owned());
                    }
                }
            }
        }
    }
    let mut resolved = BTreeMap::new();
    for (type_name, ty) in &set.object_types {
        let mut combined = BTreeSet::new();
        for subj in type_governed_subjects(set, ty) {
            if let Some(fields) = by_subject.get(&subj) {
                combined.extend(fields.iter().cloned());
            }
        }
        resolved.insert(type_name.clone(), combined);
    }
    resolved
}

fn is_boolean_schema_type(ty: Option<&norn_ir::JsonValue>) -> bool {
    let Some(ty) = ty else {
        return false;
    };
    if ty.as_string() == Some("boolean") {
        return true;
    }
    ty.as_array().is_some_and(|items| {
        let mut saw_bool = false;
        for item in items {
            match item.as_string() {
                Some("boolean") => saw_bool = true,
                Some("null") => {}
                _ => return false,
            }
        }
        saw_bool
    })
}

fn is_inherently_bounded(prop_type: &PropertyType, field_schema: &norn_ir::JsonValue) -> bool {
    if matches!(prop_type, PropertyType::Boolean {}) {
        return true;
    }
    if let PropertyType::Enum { values } = prop_type
        && values.len() <= 1
    {
        return true;
    }
    if let Some(obj) = field_schema.as_object() {
        if obj.get("const").is_some() {
            return true;
        }
        if is_boolean_schema_type(obj.get("type")) {
            return true;
        }
        if obj
            .get("enum")
            .and_then(norn_ir::JsonValue::as_array)
            .is_some_and(|vals| vals.len() <= 1)
        {
            return true;
        }
    }
    false
}

fn is_unconstrained_property(
    set: &ExtractedSet,
    ty: &norn_ir::ObjectTypeDef,
    field: &str,
    field_schema: &norn_ir::JsonValue,
    governed: Option<&BTreeSet<String>>,
) -> bool {
    let effective_props = effective_object_properties(set, ty);
    let Some(prop) = effective_props.iter().find(|p| p.id.as_str() == field) else {
        return false;
    };
    let key_props = effective_object_key_props(set, ty);
    let protected_props = effective_protected_props(set, ty);
    let lc_props: BTreeSet<&str> = effective_object_lifecycles(set, ty)
        .into_iter()
        .map(|lc| lc.property.as_str())
        .collect();
    !(is_inherently_bounded(&prop.property_type, field_schema)
        || prop.protected
        || protected_props.contains(field)
        || prop.computed.is_some()
        || key_props.contains(field)
        || lc_props.contains(field)
        || governed.is_some_and(|g| g.contains(field)))
}

fn v2_action_sys_params(v2_action: &norn_ir::JsonValue) -> BTreeSet<&str> {
    match v2_json_get(v2_action, "systemParams") {
        Some(norn_ir::JsonValue::Object(map)) => map.keys().map(String::as_str).collect(),
        Some(norn_ir::JsonValue::Array(items)) => items
            .iter()
            .filter_map(norn_ir::JsonValue::as_string)
            .collect(),
        Some(
            norn_ir::JsonValue::Null
            | norn_ir::JsonValue::Bool(_)
            | norn_ir::JsonValue::Number(_)
            | norn_ir::JsonValue::String(_),
        )
        | None => BTreeSet::new(),
    }
}

fn collect_v2_unconstrained_writes(
    set: &ExtractedSet,
    action: &norn_ir::ActionRoot,
    v2_action: &norn_ir::JsonValue,
    governed_props: &BTreeMap<String, BTreeSet<String>>,
    out: &mut Vec<UnconstrainedWriteFinding>,
) {
    let mut checked_params = BTreeSet::new();
    for pre in &action.preconditions {
        if let Ok(reads) = norn_expr::expression_reads(pre.as_str(), "input") {
            checked_params.extend(reads.fields);
        }
    }
    for guard in v2_json_array(v2_action, "preconditions") {
        if let Some(rule) = v2_json_get(guard, "rule") {
            checked_params.extend(v2_rule_used_params(rule));
        } else if let Some(expr) = guard.as_string()
            && let Ok(reads) = norn_expr::expression_reads(expr, "input")
        {
            checked_params.extend(reads.fields);
        }
    }
    let top_props = action
        .input_schema
        .get("properties")
        .and_then(norn_ir::JsonValue::as_object);
    let input_props = top_props
        .and_then(|props| props.get("input"))
        .and_then(norn_ir::JsonValue::as_object)
        .and_then(|input| input.get("properties"))
        .and_then(norn_ir::JsonValue::as_object)
        .or(top_props);
    let sys_params = v2_action_sys_params(v2_action);
    let null = norn_ir::JsonValue::Null;

    for write in v2_json_array(v2_action, "writes") {
        let (Some(object_type), Some(property)) = (
            v2_json_str(write, "objectType"),
            v2_json_str(write, "property"),
        ) else {
            continue;
        };
        let Some(ty) = set.object_types.get(object_type) else {
            continue;
        };
        let unchecked_keys: Vec<String> = if let Some(rule) = v2_json_get(write, "rule") {
            let keys: Vec<String> = v2_rule_used_params(rule)
                .into_iter()
                .filter(|p| {
                    !p.starts_with("__norn_")
                        && !BTreeSet::contains(&sys_params, p.as_str())
                        && !BTreeSet::contains(&checked_params, p)
                })
                .collect();
            if keys.is_empty() {
                continue;
            }
            keys
        } else {
            if property.starts_with("__norn_")
                || BTreeSet::contains(&sys_params, property)
                || BTreeSet::contains(&checked_params, property)
            {
                continue;
            }
            vec![property.to_owned()]
        };
        for key in &unchecked_keys {
            let field_schema = input_props
                .and_then(|props| props.get(key.as_str()).or_else(|| props.get(property)))
                .unwrap_or(&null);
            if is_unconstrained_property(
                set,
                ty,
                property,
                field_schema,
                governed_props.get(object_type),
            ) {
                out.push(UnconstrainedWriteFinding {
                    action_id: action.action_id.clone(),
                    object_type: object_type.to_owned(),
                    property: property.to_owned(),
                });
                break;
            }
        }
    }

    collect_v2_owned_row_writes(
        set,
        action,
        v2_action,
        &checked_params,
        input_props,
        governed_props,
        out,
    );
}

fn collect_v2_owned_row_writes(
    set: &ExtractedSet,
    action: &norn_ir::ActionRoot,
    v2_action: &norn_ir::JsonValue,
    checked_params: &BTreeSet<String>,
    input_props: Option<&BTreeMap<String, norn_ir::JsonValue>>,
    governed_props: &BTreeMap<String, BTreeSet<String>>,
    out: &mut Vec<UnconstrainedWriteFinding>,
) {
    for rows in v2_json_array(v2_action, "ownedRows") {
        let (Some(child_type), Some(input_name)) =
            (v2_json_str(rows, "childType"), v2_json_str(rows, "input"))
        else {
            continue;
        };
        if BTreeSet::contains(checked_params, input_name) {
            continue;
        }
        let Some(ty) = set.object_types.get(child_type) else {
            continue;
        };
        let Some(item_props) = input_props
            .and_then(|props| props.get(input_name))
            .and_then(|spec| v2_json_get(spec, "items"))
            .and_then(|items| v2_json_get(items, "properties"))
            .and_then(norn_ir::JsonValue::as_object)
        else {
            continue;
        };
        for (field, field_schema) in item_props {
            if is_unconstrained_property(
                set,
                ty,
                field,
                field_schema,
                governed_props.get(child_type),
            ) {
                out.push(UnconstrainedWriteFinding {
                    action_id: action.action_id.clone(),
                    object_type: child_type.to_owned(),
                    property: field.clone(),
                });
            }
        }
    }
}

pub(super) fn collect_unconstrained_writes(set: &ExtractedSet) -> Vec<UnconstrainedWriteFinding> {
    let governed_props = collect_governed_properties(set);
    let mut out = Vec::new();
    for action in &set.actions {
        if action.effect_program.is_none()
            && let Some(v2_action) = action_v2_decl(action)
        {
            collect_v2_unconstrained_writes(set, action, v2_action, &governed_props, &mut out);
            continue;
        }
        let Some(ActionEffectProgram::UpsertInputObject { object_kind, .. }) =
            &action.effect_program
        else {
            continue;
        };
        let Some(ty) = set.object_types.get(object_kind) else {
            continue;
        };
        let Some(props) = action
            .input_schema
            .get("properties")
            .and_then(norn_ir::JsonValue::as_object)
        else {
            continue;
        };
        let derived: BTreeSet<&str> = action.derive.iter().map(|d| d.field.as_str()).collect();
        let mut checked_inputs = BTreeSet::new();
        for pre in &action.preconditions {
            if let Ok(reads) = norn_expr::expression_reads(pre.as_str(), "input") {
                checked_inputs.extend(reads.fields);
            }
        }
        let effective_props = effective_object_properties(set, ty);
        let key_props = effective_object_key_props(set, ty);
        let protected_props = effective_protected_props(set, ty);
        let lc_props: BTreeSet<&str> = effective_object_lifecycles(set, ty)
            .into_iter()
            .map(|lc| lc.property.as_str())
            .collect();
        let link_fields: BTreeSet<&str> = action
            .create_links
            .iter()
            .map(|l| l.target_id_field.as_str())
            .collect();
        let governed = governed_props.get(object_kind);

        for (field, field_schema) in props {
            let Some(prop) = effective_props.iter().find(|p| p.id.as_str() == field) else {
                continue;
            };
            if is_inherently_bounded(&prop.property_type, field_schema)
                || prop.protected
                || protected_props.contains(field.as_str())
                || prop.computed.is_some()
                || key_props.contains(field.as_str())
                || lc_props.contains(field.as_str())
                || link_fields.contains(field.as_str())
                || derived.contains(field.as_str())
                || checked_inputs.contains(field.as_str())
                || governed.is_some_and(|set| set.contains(field.as_str()))
            {
                continue;
            }
            out.push(UnconstrainedWriteFinding {
                action_id: action.action_id.clone(),
                object_type: object_kind.clone(),
                property: field.clone(),
            });
        }
    }
    out.sort();
    out.dedup();
    out
}
