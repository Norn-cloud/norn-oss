use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::diff::Snapshot;
use super::frontier::{includes_type, payloads, roles};
use super::search::{Choices, Target};
use super::session::WorldId;

pub(super) fn actor_roles(step: &norn_ir::RuntimeValue) -> impl Iterator<Item = &str> {
    step.pointer("/actor/roles")
        .and_then(norn_ir::RuntimeValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(norn_ir::RuntimeValue::as_str)
}

pub(super) fn candidate(
    snapshot: &Snapshot,
    principals: &[Value],
    target: &Target,
    random: &mut Choices,
    serial: WorldId,
) -> Value {
    let actions: Vec<_> = payloads(snapshot, "action")
        .filter(|action| action.get("effectProgram").is_some())
        .collect();
    let preferred = match target {
        Target::TriggerAction { action_id, .. } => actions
            .iter()
            .copied()
            .find(|action| action.get("actionId").and_then(Value::as_str) == Some(action_id)),
        Target::MaximizeCoverage | Target::ReachState { .. } | Target::CheckInvariant { .. } => {
            None
        }
    };
    let arbitrary = random.choose(&actions).copied();
    let Some(action) = random
        .choose(&[preferred, arbitrary])
        .copied()
        .flatten()
        .or_else(|| random.choose(&actions).copied())
    else {
        return json!({"op":"advance_clock","ms":1});
    };
    if random.choose(&[0, 1, 1, 1, 1, 1, 1, 1]) == Some(&0) {
        return json!({"op":"advance_clock","ms":random.choose(&[1, 1000, 60_000, 86_400_000])});
    }
    let declared_roles: BTreeSet<_> = roles(snapshot)
        .into_iter()
        .chain(["member", "viewer", "owner"])
        .collect();
    let actors: Vec<_> = if principals.is_empty() {
        declared_roles
            .into_iter()
            .map(|role| json!({"userId":format!("explore-{role}"),"roles":[role]}))
            .collect()
    } else {
        principals.to_vec()
    };
    let preferred_role = if let Target::TriggerAction { role, .. } = target {
        role.as_deref()
    } else {
        None
    };
    let actor = preferred_role
        .and_then(|role| {
            actors.iter().find(|candidate| {
                array(candidate.get("roles")).any(|value| value.as_str() == Some(role))
            })
        })
        .or_else(|| random.choose(&actors));
    let input = action_input(action, snapshot, serial, random);
    json!({"op":"action","actionId":action.get("actionId"),"actor":actor,"input":input,
        "idempotencyKey":format!("explore-{}",serial.0)})
}

fn action_input(
    action: &Value,
    snapshot: &Snapshot,
    serial: WorldId,
    random: &mut Choices,
) -> Map<String, Value> {
    let properties = action
        .pointer("/inputSchema/properties")
        .and_then(Value::as_object);
    let mut input: Map<_, _> = array(action.pointer("/inputSchema/required"))
        .filter_map(Value::as_str)
        .filter_map(|name| Some((name.to_owned(), sample(properties?.get(name)?, random, 0))))
        .collect();
    let program = action.get("effectProgram");
    if let Some(field) = program
        .and_then(|program| program.get("objectIdField"))
        .and_then(Value::as_str)
        && properties.is_some_and(|properties| properties.contains_key(field))
    {
        let kind = program
            .and_then(|program| program.get("objectKind"))
            .and_then(Value::as_str);
        let ids: Vec<_> = snapshot
            .rows
            .keys()
            .filter_map(|(ty, id)| {
                kind.is_some_and(|kind| includes_type(snapshot, ty, kind))
                    .then_some(id)
            })
            .collect();
        let id = if random.choose(&[true, true, false]) == Some(&true) {
            random.choose(&ids).copied()
        } else {
            None
        };
        input.insert(
            field.to_owned(),
            id.map_or_else(|| json!(format!("object-{}", serial.0)), |id| json!(id)),
        );
    }
    input
}

fn sample(schema: &Value, random: &mut Choices, depth: usize) -> Value {
    if depth > 4 {
        return Value::Null;
    }
    if let Some(value) = schema.get("const") {
        return value.clone();
    }
    if let Some(value) = schema
        .get("enum")
        .and_then(Value::as_array)
        .and_then(|values| random.choose(values))
    {
        return value.clone();
    }
    let choices = match schema.get("type").and_then(Value::as_str) {
        Some("boolean") => vec![json!(true), json!(false)],
        Some("integer" | "number") => vec![json!(0), json!(1), json!(-1), json!(100)],
        Some("array") => return json!([]),
        Some("object") => {
            let fields: Map<_, _> = array(schema.get("required"))
                .filter_map(Value::as_str)
                .filter_map(|name| {
                    Some((
                        name.to_owned(),
                        sample(
                            schema.get("properties")?.get(name)?,
                            random,
                            depth.saturating_add(1),
                        ),
                    ))
                })
                .collect();
            return Value::Object(fields);
        }
        _ => vec![json!("sample"), json!("0"), json!("1"), json!("")],
    };
    let choices: Vec<_> = schema
        .get("minimum")
        .into_iter()
        .chain(schema.get("maximum"))
        .cloned()
        .chain(choices)
        .collect();
    random.choose(&choices).cloned().unwrap_or_default()
}

fn array(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}
