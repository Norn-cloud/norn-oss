//! Action write slots and declared gates, shared by reachability and similarity.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;

use super::index::{Bundle, Document, get, items, members, string};

pub(super) fn target(action: &JsonValue) -> Option<&str> {
    get(action, "effectProgram")
        .and_then(|effect| string(effect, "objectKind"))
        .or_else(|| string(action, "objectType"))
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
