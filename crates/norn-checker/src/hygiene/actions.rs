//! Action write slots and declared gates, shared by reachability and similarity.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;

use super::index::{Bundle, Document, get, items, members, string};

pub(super) const V2_EXT: &str = "norn.v2/1.0.0";

pub(super) fn v2_ext(payload: &JsonValue) -> Option<&JsonValue> {
    get(payload, "extensions").and_then(|e| get(e, V2_EXT))
}

pub(super) fn v2_action(payload: &JsonValue) -> Option<&JsonValue> {
    v2_ext(payload).and_then(|e| get(e, "action"))
}

pub(super) fn json_usize(value: &JsonValue) -> Option<usize> {
    let JsonValue::Number(num) = value else {
        return None;
    };
    let text = num.to_string();
    text.strip_suffix(".0").unwrap_or(&text).parse().ok()
}

pub(super) fn v2_rule_enum_literal(rule: &JsonValue) -> Option<&str> {
    let body = get(rule, "program").and_then(|p| get(p, "body"))?;
    let res = get(body, "result").and_then(json_usize)?;
    let bound = items(body, "lets")
        .iter()
        .find(|e| get(e, "id").and_then(json_usize) == Some(res))?;
    let op = get(bound, "op")?;
    if string(op, "kind")? != "const" {
        return None;
    }
    let val = get(op, "value")?;
    (string(val, "kind")? == "enum")
        .then(|| string(val, "value"))
        .flatten()
}

fn v2_primary_target(v2: &JsonValue) -> Option<&str> {
    if let Some(contract) = get(v2, "contract") {
        let (mut consume, mut pin, mut produce) = (None, None, None);
        for binding in items(contract, "bindings") {
            match string(binding, "mode") {
                Some("consume") if consume.is_none() => consume = string(binding, "objectType"),
                Some("pin") if pin.is_none() => pin = string(binding, "objectType"),
                Some("produce") if produce.is_none() => produce = string(binding, "objectType"),
                _ => {}
            }
        }
        if let Some(ty) = consume.or(pin).or(produce) {
            return Some(ty);
        }
    }
    items(v2, "writes")
        .iter()
        .chain(items(v2, "linkWrites"))
        .find_map(|e| string(e, "objectType"))
        .or_else(|| {
            items(v2, "ownedRows")
                .iter()
                .find_map(|r| string(r, "childType"))
        })
}

pub(super) fn target(action: &JsonValue) -> Option<&str> {
    get(action, "effectProgram")
        .and_then(|e| string(e, "objectKind"))
        .or_else(|| string(action, "objectType"))
        .or_else(|| v2_action(action).and_then(v2_primary_target))
        .or_else(|| {
            items(action, "writes")
                .iter()
                .find_map(|w| string(w, "entityKind"))
        })
}

fn add_receipt_fields<'a>(receipt: &'a JsonValue, fields: &mut BTreeSet<&'a str>) {
    fields.extend(string(receipt, "digestProperty"));
    fields.extend(
        get(receipt, "resultBindings")
            .into_iter()
            .flat_map(members)
            .map(|(k, _)| k),
    );
}

pub(super) fn fields(action: &JsonValue) -> BTreeSet<&str> {
    let mut fields = BTreeSet::new();
    if let Some(effect) = get(action, "effectProgram") {
        match string(effect, "kind") {
            Some("upsert_input_object") => {
                if let Some(props) = get(action, "inputSchema").and_then(|s| get(s, "properties")) {
                    let id = string(effect, "objectIdField");
                    fields.extend(members(props).map(|(k, _)| k).filter(|k| Some(*k) != id));
                }
            }
            Some("mutate_parent_with_rows") => {
                let props = string(effect, "parentValuesField")
                    .and_then(|k| {
                        get(action, "inputSchema")
                            .and_then(|s| get(s, "properties"))
                            .and_then(|i| get(i, k))
                    })
                    .and_then(|p| get(p, "properties"));
                fields.extend(props.into_iter().flat_map(members).map(|(k, _)| k));
            }
            Some("fire_transition") => {
                fields.extend(string(effect, "lifecycle"));
                fields.extend(
                    get(effect, "setFields")
                        .into_iter()
                        .flat_map(members)
                        .map(|(k, _)| k),
                );
                if let Some(r) = get(effect, "acceptReceipt") {
                    add_receipt_fields(r, &mut fields);
                }
            }
            _ => {}
        }
    } else if let Some(v2) = v2_action(action) {
        for (slot, key) in [
            ("writes", "property"),
            ("linkWrites", "link"),
            ("ownedRows", "collection"),
            ("transfers", "property"),
        ] {
            fields.extend(items(v2, slot).iter().filter_map(|e| string(e, key)));
        }
        if let Some(r) = get(v2, "acceptReceipt") {
            add_receipt_fields(r, &mut fields);
        }
        if fields.is_empty() {
            let inp = get(action, "inputSchema")
                .and_then(|s| get(s, "properties"))
                .and_then(|p| get(p, "input"))
                .and_then(|i| get(i, "properties"))
                .or_else(|| get(v2, "inputSchema"));
            fields.extend(inp.into_iter().flat_map(members).map(|(k, _)| k));
        }
    } else if !items(action, "writes").is_empty()
        && let Some(props) = get(action, "inputSchema").and_then(|s| get(s, "properties"))
    {
        let inp = get(props, "input")
            .and_then(|i| get(i, "properties"))
            .unwrap_or(props);
        fields.extend(members(inp).map(|(k, _)| k));
    }
    fields.extend(
        get(action, "mutations")
            .into_iter()
            .flat_map(members)
            .map(|(k, _)| k),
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
        if let Some(val) = get(action, slot) {
            for entry in val.as_array().unwrap_or_else(|| std::slice::from_ref(val)) {
                let name = entry
                    .as_string()
                    .or_else(|| {
                        ["id", "artifactId", "expression", "policy", "role", "name"]
                            .into_iter()
                            .find_map(|k| string(entry, k))
                    })
                    .filter(|n| !n.trim().is_empty());
                if let Some(n) = name {
                    gates.insert(format!("{label} `{}`", n.trim()), slot);
                } else if matches!(entry, JsonValue::Bool(true)) {
                    gates.insert(format!("{label} `required`"), slot);
                }
            }
        }
    }
    if let Some(effect) = get(action, "effectProgram")
        && let Some(lc) = string(effect, "lifecycle")
    {
        let mut cur = target(action);
        for _ in 0..=objects.len() {
            let Some(&obj) = cur.and_then(|n| objects.get(n)) else {
                break;
            };
            let mut matched = false;
            for m in items(obj, "lifecycles")
                .iter()
                .filter(|m| string(m, "property") == Some(lc))
            {
                matched = true;
                for t in items(m, "transitions")
                    .iter()
                    .filter(|t| string(t, "id") == string(effect, "transition"))
                {
                    for g in items(t, "guards") {
                        if let Ok(prog) = g.decode::<norn_ir::v2::core::CoreProgram>()
                            && let Ok(id) = crate::lifecycle_guard::fingerprint(&prog)
                        {
                            gates.insert(format!("guard `{id}`"), "effectProgram");
                        }
                    }
                }
            }
            if matched {
                break;
            }
            cur = string(obj, "extends");
        }
    }
    if let Some(v2) = v2_action(action) {
        let pres = items(v2, "preconditions");
        for g in pres {
            let name = string(g, "refusal")
                .or_else(|| get(g, "rule").and_then(|r| string(r, "ruleId")))
                .or_else(|| g.as_string())
                .filter(|n| !n.trim().is_empty());
            if let Some(n) = name {
                gates.insert(format!("guard `{}`", n.trim()), "extensions");
            }
        }
        if pres.is_empty() {
            for r in items(v2, "refusals")
                .iter()
                .filter_map(JsonValue::as_string)
                .filter(|c| !c.trim().is_empty())
            {
                gates.insert(format!("guard `{}`", r.trim()), "extensions");
            }
        }
        if let Some(receipt) = get(v2, "acceptReceipt")
            && !matches!(receipt, JsonValue::Null)
        {
            let name = string(receipt, "manifestDigest")
                .filter(|d| !d.trim().is_empty())
                .unwrap_or("required");
            gates.insert(format!("receipt `{}`", name.trim()), "extensions");
        }
        if get(action, "access").is_none()
            && let Some(acc) = string(v2, "access").filter(|n| !n.trim().is_empty())
        {
            gates.insert(format!("authorization `{}`", acc.trim()), "extensions");
        }
    }
    gates
}

pub(super) fn objects<'a>(bundle: &'a Bundle<'_>) -> BTreeMap<&'a str, &'a JsonValue> {
    bundle
        .documents
        .iter()
        .filter_map(|d| d.object().map(|o| (o.name, o.root)))
        .collect()
}
