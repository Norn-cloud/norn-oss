//! Action write slots and declared gates, shared by reachability and similarity.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;

use super::index::{Bundle, Document, get, items, members, string};

pub(super) const V2_EXT: &str = "norn.v2/1.0.0";

pub(super) fn v2_ext(payload: &JsonValue) -> Option<&JsonValue> {
    get(payload, "extensions").and_then(|ext| get(ext, V2_EXT))
}

pub(super) fn v2_action(payload: &JsonValue) -> Option<&JsonValue> {
    v2_ext(payload).and_then(|ext| get(ext, "action"))
}

pub(super) fn json_usize(value: &JsonValue) -> Option<usize> {
    let JsonValue::Number(num) = value else {
        return None;
    };
    let text = num.to_string();
    text.strip_suffix(".0")
        .unwrap_or(&text)
        .parse::<usize>()
        .ok()
}

pub(super) fn v2_rule_enum_literal(rule: &JsonValue) -> Option<&str> {
    if let Some(body) = get(rule, "program").and_then(|p| get(p, "body"))
        && let Some(result) = get(body, "result").and_then(json_usize)
        && let Some(bound) = items(body, "lets")
            .iter()
            .find(|entry| get(entry, "id").and_then(json_usize) == Some(result))
        && let Some(op) = get(bound, "op")
        && string(op, "kind") == Some("const")
        && let Some(val) = get(op, "value")
        && string(val, "kind") == Some("enum")
        && let Some(state) = string(val, "value")
    {
        return Some(state);
    }
    let body = string(rule, "body")?.trim();
    body.strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .filter(|inner| !inner.is_empty() && !inner.contains('"'))
}

fn v2_primary_target(v2: &JsonValue) -> Option<&str> {
    if let Some(contract) = get(v2, "contract") {
        let (mut consume, mut pin, mut produce) = (None, None, None);
        for binding in items(contract, "bindings") {
            let Some(object_type) = string(binding, "objectType") else {
                continue;
            };
            match string(binding, "mode") {
                Some("consume") if consume.is_none() => consume = Some(object_type),
                Some("pin") if pin.is_none() => pin = Some(object_type),
                Some("produce") if produce.is_none() => produce = Some(object_type),
                _ => {}
            }
        }
        if let Some(found) = consume.or(pin).or(produce) {
            return Some(found);
        }
    }
    items(v2, "writes")
        .iter()
        .chain(items(v2, "linkWrites"))
        .find_map(|entry| string(entry, "objectType"))
        .or_else(|| {
            items(v2, "ownedRows")
                .iter()
                .find_map(|rows| string(rows, "childType"))
        })
}

pub(super) fn target(action: &JsonValue) -> Option<&str> {
    get(action, "effectProgram")
        .and_then(|effect| string(effect, "objectKind"))
        .or_else(|| string(action, "objectType"))
        .or_else(|| v2_action(action).and_then(v2_primary_target))
        .or_else(|| {
            items(action, "writes")
                .iter()
                .find_map(|write| string(write, "entityKind"))
        })
}

fn v2_fields<'a>(action: &'a JsonValue, v2: &'a JsonValue, fields: &mut BTreeSet<&'a str>) {
    fields.extend(
        items(v2, "writes")
            .iter()
            .filter_map(|write| string(write, "property")),
    );
    fields.extend(
        items(v2, "linkWrites")
            .iter()
            .filter_map(|link| string(link, "link")),
    );
    fields.extend(
        items(v2, "ownedRows")
            .iter()
            .filter_map(|rows| string(rows, "collection")),
    );
    fields.extend(
        items(v2, "transfers")
            .iter()
            .filter_map(|transfer| string(transfer, "property")),
    );
    if let Some(receipt) = get(v2, "acceptReceipt") {
        fields.extend(string(receipt, "digestProperty"));
        fields.extend(
            get(receipt, "resultBindings")
                .into_iter()
                .flat_map(members)
                .map(|(key, _)| key),
        );
    }
    if fields.is_empty() {
        let input_props = get(action, "inputSchema")
            .and_then(|schema| get(schema, "properties"))
            .and_then(|props| get(props, "input"))
            .and_then(|input| get(input, "properties"))
            .or_else(|| get(v2, "inputSchema"));
        fields.extend(input_props.into_iter().flat_map(members).map(|(k, _)| k));
    }
}

fn v2_gates<'a>(
    action: &'a JsonValue,
    v2: &'a JsonValue,
    gates: &mut BTreeMap<String, &'a str>,
) {
    let preconditions = items(v2, "preconditions");
    for guard in preconditions {
        let name = string(guard, "refusal")
            .or_else(|| {
                get(guard, "rule")
                    .and_then(|rule| string(rule, "body").or_else(|| string(rule, "ruleId")))
            })
            .or_else(|| guard.as_string())
            .filter(|name| !name.trim().is_empty());
        if let Some(name) = name {
            gates.insert(format!("guard `{}`", name.trim()), "extensions");
        }
    }
    if preconditions.is_empty() {
        for refusal in items(v2, "refusals")
            .iter()
            .filter_map(JsonValue::as_string)
            .filter(|code| !code.trim().is_empty())
        {
            gates.insert(format!("guard `{}`", refusal.trim()), "extensions");
        }
    }
    if let Some(receipt) = get(v2, "acceptReceipt")
        && !matches!(receipt, JsonValue::Null)
    {
        let name = string(receipt, "manifestDigest")
            .filter(|digest| !digest.trim().is_empty())
            .unwrap_or("required");
        gates.insert(format!("receipt `{}`", name.trim()), "extensions");
    }
    if get(action, "access").is_none()
        && let Some(access) = string(v2, "access").filter(|name| !name.trim().is_empty())
    {
        gates.insert(format!("authorization `{}`", access.trim()), "extensions");
    }
}

pub(super) fn fields(action: &JsonValue) -> BTreeSet<&str> {
    let mut fields = BTreeSet::new();
    if let Some(effect) = get(action, "effectProgram") {
        match string(effect, "kind") {
            Some("upsert_input_object") => {
                if let Some(properties) =
                    get(action, "inputSchema").and_then(|schema| get(schema, "properties"))
                {
                    let id = string(effect, "objectIdField");
                    fields.extend(
                        members(properties)
                            .map(|(key, _)| key)
                            .filter(|key| Some(*key) != id),
                    );
                }
            }
            Some("mutate_parent_with_rows") => {
                if let Some(properties) = string(effect, "parentValuesField")
                    .and_then(|key| {
                        get(action, "inputSchema")
                            .and_then(|schema| get(schema, "properties"))
                            .and_then(|input| get(input, key))
                    })
                    .and_then(|parent| get(parent, "properties"))
                {
                    fields.extend(members(properties).map(|(key, _)| key));
                }
            }
            Some("fire_transition") => {
                fields.extend(string(effect, "lifecycle"));
                fields.extend(
                    get(effect, "setFields")
                        .into_iter()
                        .flat_map(members)
                        .map(|(key, _)| key),
                );
                if let Some(receipt) = get(effect, "acceptReceipt") {
                    fields.extend(string(receipt, "digestProperty"));
                    fields.extend(
                        get(receipt, "resultBindings")
                            .into_iter()
                            .flat_map(members)
                            .map(|(key, _)| key),
                    );
                }
            }
            _ => {}
        }
    } else if let Some(v2) = v2_action(action) {
        v2_fields(action, v2, &mut fields);
    } else if !items(action, "writes").is_empty()
        && let Some(properties) =
            get(action, "inputSchema").and_then(|schema| get(schema, "properties"))
    {
        let input_props = get(properties, "input")
            .and_then(|input| get(input, "properties"))
            .unwrap_or(properties);
        fields.extend(members(input_props).map(|(key, _)| key));
    }
    fields.extend(
        get(action, "mutations")
            .into_iter()
            .flat_map(members)
            .map(|(key, _)| key),
    );
    fields
}

pub(super) fn gates<'a>(
    document: &'a Document<'_>,
    objects: &BTreeMap<&str, &JsonValue>,
) -> BTreeMap<String, &'a str> {
    let action = &document.payload;
    let mut gates = BTreeMap::new();
    for (slot, label) in [
        ("preconditions", "guard"),
        ("guards", "guard"),
        ("lawChecks", "law"),
        ("approval", "approval"),
        ("approvals", "approval"),
        ("approvalPolicy", "approval"),
        ("access", "authorization"),
        ("authz", "authorization"),
        ("independentOf", "independent principal"),
    ] {
        if let Some(value) = get(action, slot) {
            for entry in value
                .as_array()
                .unwrap_or_else(|| std::slice::from_ref(value))
            {
                let name = entry
                    .as_string()
                    .or_else(|| string(entry, "id"))
                    .or_else(|| string(entry, "artifactId"))
                    .or_else(|| string(entry, "expression"))
                    .or_else(|| string(entry, "policy"))
                    .or_else(|| string(entry, "role"))
                    .or_else(|| string(entry, "name"))
                    .filter(|name| !name.trim().is_empty());
                if let Some(name) = name {
                    gates.insert(format!("{label} `{}`", name.trim()), slot);
                } else if matches!(entry, JsonValue::Bool(true)) {
                    gates.insert(format!("{label} `required`"), slot);
                }
            }
        }
    }
    if let Some(effect) = get(action, "effectProgram")
        && let Some(lifecycle) = string(effect, "lifecycle")
    {
        let mut current = target(action);
        for _ in 0..=objects.len() {
            let Some(&object) = current.and_then(|name| objects.get(name)) else {
                break;
            };
            let mut matched = false;
            for machine in items(object, "lifecycles")
                .iter()
                .filter(|machine| string(machine, "property") == Some(lifecycle))
            {
                matched = true;
                for transition in items(machine, "transitions")
                    .iter()
                    .filter(|transition| string(transition, "id") == string(effect, "transition"))
                {
                    for guard in items(transition, "guards")
                        .iter()
                        .filter_map(JsonValue::as_string)
                        .filter(|guard| !guard.trim().is_empty())
                    {
                        gates.insert(format!("guard `{}`", guard.trim()), "effectProgram");
                    }
                }
            }
            if matched {
                break;
            }
            current = string(object, "extends");
        }
    }
    if let Some(v2) = v2_action(action) {
        v2_gates(action, v2, &mut gates);
    }
    gates
}

pub(super) fn objects<'a>(bundle: &'a Bundle<'_>) -> BTreeMap<&'a str, &'a JsonValue> {
    bundle
        .documents
        .iter()
        .filter_map(|document| {
            let object = document.object()?;
            Some((object.name, object.root))
        })
        .collect()
}
