use std::collections::BTreeSet;

use norn_ir::RuntimeValue;
use serde_json::{Map, Value, json};

use super::diff::Snapshot;
use super::frontier::{includes_type, payloads, roles};
use super::search::{Choices, Target};
use super::session::WorldId;

/// Context passed into adversarial candidate generation for one exploration step.
pub(super) struct CandidateInput<'a> {
    pub snapshot: &'a Snapshot,
    pub principals: &'a [Value],
    pub history: &'a [&'a RuntimeValue],
    pub created_ids: &'a [Option<&'a str>],
    pub target: &'a Target,
    pub serial: WorldId,
    pub step_index: usize,
}

pub(super) fn actor_roles(step: &RuntimeValue) -> impl Iterator<Item = &str> {
    step.pointer("/actor/roles")
        .and_then(RuntimeValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(RuntimeValue::as_str)
}

pub(super) fn actor_user_id(step: &RuntimeValue) -> Option<&str> {
    step.pointer("/actor/userId").and_then(RuntimeValue::as_str)
}

/// Extract declared SLA, timer, or deadline durations (in ms) from admitted artifacts.
pub(super) fn declared_deadlines(snapshot: &Snapshot) -> Vec<u64> {
    let mut found = BTreeSet::new();
    for artifact in &snapshot.artifacts {
        if let Some(payload) = artifact.get("payload") {
            collect_deadlines(payload, 0, &mut found);
        }
    }
    if found.is_empty() {
        vec![1_000, 60_000, 3_600_000, 86_400_000]
    } else {
        found.into_iter().collect()
    }
}

fn collect_deadlines(value: &Value, depth: usize, out: &mut BTreeSet<u64>) {
    if depth > 8 {
        return;
    }
    match value {
        Value::Object(map) => {
            for (key, entry) in map {
                if let Some(num) = entry.as_u64()
                    && num > 0
                {
                    let scaled = match key.as_str() {
                        "deadlineMs" | "slaMs" | "timeoutMs" | "afterMs" | "delayMs"
                        | "durationMs" | "windowMs" | "expiresAfterMs" | "graceMs" => Some(num),
                        "deadlineSeconds" | "slaSeconds" | "timeoutSeconds" => {
                            Some(num.saturating_mul(1_000))
                        }
                        "deadlineHours" | "slaHours" | "timeoutHours" => {
                            Some(num.saturating_mul(3_600_000))
                        }
                        _ => None,
                    };
                    if let Some(ms) = scaled {
                        out.insert(ms);
                    }
                }
                collect_deadlines(entry, depth.saturating_add(1), out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_deadlines(item, depth.saturating_add(1), out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// Declared `(lifecycle_property, non_terminal_states)` pairs for `kind`.
pub(super) fn non_terminal_states(
    snapshot: &Snapshot,
    kind: &str,
) -> Vec<(String, BTreeSet<String>)> {
    let mut result = Vec::new();
    for def in &snapshot.object_types {
        if def.get("name").and_then(Value::as_str) != Some(kind) {
            continue;
        }
        for lifecycle in array(def.get("lifecycles")) {
            let Some(property) = lifecycle.get("property").and_then(Value::as_str) else {
                continue;
            };
            let terminals: BTreeSet<&str> = array(lifecycle.get("terminal"))
                .filter_map(Value::as_str)
                .collect();
            let mut states: BTreeSet<String> = array(lifecycle.get("initial"))
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            for transition in array(lifecycle.get("transitions")) {
                states.extend(
                    array(transition.get("from"))
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
                if let Some(to) = transition.get("to").and_then(Value::as_str) {
                    states.insert(to.to_owned());
                }
            }
            for term in terminals {
                states.remove(term);
            }
            if !states.is_empty() {
                result.push((property.to_owned(), states));
            }
        }
    }
    result
}

/// Generate the next deterministic adversarial scenario step for `ctx`.
pub(super) fn candidate(ctx: &CandidateInput<'_>, random: &mut Choices) -> Value {
    let actions: Vec<_> = payloads(ctx.snapshot, "action")
        .filter(|action| action.get("effectProgram").is_some())
        .collect();
    if actions.is_empty() {
        return json!({"op": "advance_clock", "ms": 1});
    }
    let actors = dual_actors(ctx.snapshot, ctx.principals);
    match ctx.target {
        Target::SodLoophole {
            creator_action_id,
            approver_action_id,
        } => sod_candidate(
            ctx,
            &actions,
            &actors,
            creator_action_id,
            approver_action_id,
            random,
        ),
        Target::SerialRace {
            action_a,
            action_b,
            object_type,
        } => race_candidate(
            ctx,
            &actions,
            &actors,
            action_a,
            action_b,
            object_type.as_deref(),
            random,
        ),
        Target::SlaDeadEnd {
            object_type,
            deadline_ms,
        } => sla_candidate(ctx, &actions, &actors, object_type, *deadline_ms, random),
        Target::MaximizeCoverage
        | Target::ReachState { .. }
        | Target::TriggerAction { .. }
        | Target::CheckInvariant { .. } => general_candidate(ctx, &actions, &actors, random),
    }
}

fn sod_candidate(
    ctx: &CandidateInput<'_>,
    actions: &[&Value],
    actors: &[Value],
    creator_action_id: &str,
    approver_action_id: &str,
    random: &mut Choices,
) -> Value {
    let is_creator = |index: &usize| {
        ctx.history
            .get(*index)
            .and_then(|step| step.get("actionId"))
            .and_then(RuntimeValue::as_str)
            == Some(creator_action_id)
    };
    let created_at = |index: &usize| ctx.created_ids.get(*index).copied().flatten();
    let creator_index = (0..ctx.history.len())
        .rev()
        .filter(is_creator)
        .find(|index| created_at(index).is_some())
        .or_else(|| (0..ctx.history.len()).rev().find(is_creator));
    let prior_creator = creator_index.and_then(|index| ctx.history.get(index).copied());
    if let Some(prev) = prior_creator
        && let Some(approver) = find_action(actions, approver_action_id)
    {
        let mut actor = prev
            .get("actor")
            .and_then(|val| serde_json::to_value(val).ok())
            .or_else(|| random.choose(actors).cloned())
            .unwrap_or_else(|| json!({"userId": "explore-creator-a", "roles": ["owner"]}));
        if ctx.step_index.checked_rem(2) == Some(1) {
            promote_actor_roles(&mut actor, ctx.snapshot);
        }
        let mut input = action_input(approver, ctx.snapshot, ctx.serial, random, true);
        let created = creator_index.as_ref().and_then(created_at);
        reuse_object_id_from_step(approver, prev, created, &mut input);
        return action_step(approver_action_id, &actor, &input, ctx.serial);
    }
    if let Some(creator) = find_action(actions, creator_action_id) {
        let actor_idx = ctx
            .step_index
            .checked_rem(actors.len().max(1))
            .unwrap_or_default();
        let actor = actors
            .get(actor_idx)
            .or_else(|| actors.first())
            .cloned()
            .unwrap_or_else(|| json!({"userId": "explore-creator-a", "roles": ["member"]}));
        let input = action_input(creator, ctx.snapshot, ctx.serial, random, false);
        return action_step(creator_action_id, &actor, &input, ctx.serial);
    }
    general_candidate(ctx, actions, actors, random)
}

fn race_candidate(
    ctx: &CandidateInput<'_>,
    actions: &[&Value],
    actors: &[Value],
    action_a: &str,
    action_b: &str,
    object_type: Option<&str>,
    random: &mut Choices,
) -> Value {
    let has_a = history_has_action(ctx.history, action_a);
    let has_b = history_has_action(ctx.history, action_b);
    let has_rows = object_type.map_or_else(
        || !ctx.snapshot.rows.is_empty(),
        |kind| {
            ctx.snapshot
                .rows
                .keys()
                .any(|(row_kind, _)| includes_type(ctx.snapshot, row_kind, kind))
        },
    );
    if !has_rows
        && let Some(creator) = find_creator_action(actions, object_type, action_a, action_b)
    {
        let actor = pick_actor(actors, None, random);
        let input = action_input(creator, ctx.snapshot, ctx.serial, random, false);
        let id = creator
            .get("actionId")
            .and_then(Value::as_str)
            .unwrap_or(action_a);
        return action_step(id, &actor, &input, ctx.serial);
    }
    let phase = ctx.step_index.checked_rem(4).unwrap_or_default();
    let completing = has_a ^ has_b;
    if !completing
        && ctx.step_index >= 4
        && phase == 3
        && let Some(reused) = idempotency_probe(ctx.history, ctx.step_index)
    {
        return reused;
    }
    let next_id = match (has_a, has_b) {
        (true, false) => action_b,
        (false, true) => action_a,
        (false, false) | (true, true) => {
            if phase.checked_rem(2) == Some(0) {
                action_a
            } else {
                action_b
            }
        }
    };
    let Some(chosen) = find_action(actions, next_id) else {
        return general_candidate(ctx, actions, actors, random);
    };
    let mut call = Choices(race_call_seed(ctx.history, action_a, action_b, next_id));
    let actor = pick_actor(actors, None, &mut call);
    let input = action_input(chosen, ctx.snapshot, ctx.serial, &mut call, true);
    let step = action_step(next_id, &actor, &input, ctx.serial);
    if !completing && ctx.step_index >= 4 && phase == 2 && has_rows {
        return json!({
            "op": "fork",
            "world": format!("race-fork-{}", ctx.serial.0),
            "steps": [step]
        });
    }
    step
}

fn race_call_seed(history: &[&RuntimeValue], action_a: &str, action_b: &str, next_id: &str) -> u64 {
    let race_start = history
        .iter()
        .position(|step| {
            step.get("actionId")
                .and_then(RuntimeValue::as_str)
                .is_some_and(|id| id == action_a || id == action_b)
        })
        .unwrap_or(history.len());
    let anchor = race_start
        .checked_sub(1)
        .and_then(|index| history.get(index))
        .and_then(|step| serde_json::to_string(step).ok())
        .unwrap_or_default();
    let race_len = u64::try_from(race_start).unwrap_or(u64::MAX);
    next_id
        .bytes()
        .chain([0xff])
        .chain(anchor.bytes())
        .chain(race_len.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

fn sla_candidate(
    ctx: &CandidateInput<'_>,
    actions: &[&Value],
    actors: &[Value],
    object_type: &str,
    deadline_ms: Option<u64>,
    random: &mut Choices,
) -> Value {
    let has_target_row = ctx
        .snapshot
        .rows
        .keys()
        .any(|(kind, _)| kind == object_type);
    if !has_target_row {
        let writer = actions
            .iter()
            .copied()
            .find(|action| {
                action_targets_type(action, object_type)
                    && (action
                        .pointer("/effectProgram/kind")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.contains("create") || kind.contains("upsert"))
                        || array(action.get("writes")).any(|write| {
                            write.get("change").and_then(Value::as_str) == Some("created")
                        }))
            })
            .or_else(|| {
                actions
                    .iter()
                    .copied()
                    .find(|action| action_targets_type(action, object_type))
            })
            .or_else(|| random.choose(actions).copied());
        if let Some(action) = writer {
            let actor = pick_actor(actors, None, random);
            let input = action_input(action, ctx.snapshot, ctx.serial, random, false);
            if let Some(id) = action.get("actionId").and_then(Value::as_str) {
                return action_step(id, &actor, &input, ctx.serial);
            }
        }
    }
    let deadlines = declared_deadlines(ctx.snapshot);
    let jump = deadline_ms
        .or_else(|| deadlines.first().copied())
        .unwrap_or(60_000)
        .saturating_add(1);
    json!({"op": "advance_clock", "ms": jump})
}

fn general_candidate(
    ctx: &CandidateInput<'_>,
    actions: &[&Value],
    actors: &[Value],
    random: &mut Choices,
) -> Value {
    let slot = ctx.step_index.checked_rem(8).unwrap_or_default();
    if slot == 2
        && let Some(reused) = idempotency_probe(ctx.history, ctx.step_index)
    {
        return reused;
    }
    if slot == 4 && !ctx.snapshot.rows.is_empty() {
        return cross_scope_probe(ctx.snapshot, actors, random);
    }
    if slot == 6 {
        let deadlines = declared_deadlines(ctx.snapshot);
        let ms = random
            .choose(&deadlines)
            .copied()
            .unwrap_or(60_000)
            .saturating_add(u64::from(random.choose(&[0_u8, 1]).copied().unwrap_or(0)));
        return json!({"op": "advance_clock", "ms": ms});
    }
    let preferred = match ctx.target {
        Target::TriggerAction { action_id, .. } => find_action(actions, action_id),
        Target::MaximizeCoverage
        | Target::ReachState { .. }
        | Target::CheckInvariant { .. }
        | Target::SodLoophole { .. }
        | Target::SerialRace { .. }
        | Target::SlaDeadEnd { .. } => None,
    };
    let arbitrary = random.choose(actions).copied();
    let Some(action) = random
        .choose(&[preferred, arbitrary])
        .copied()
        .flatten()
        .or(arbitrary)
    else {
        return json!({"op": "advance_clock", "ms": 1});
    };
    let preferred_role = if let Target::TriggerAction { role, .. } = ctx.target {
        role.as_deref()
    } else {
        None
    };
    let actor = pick_actor(actors, preferred_role, random);
    let input = action_input(action, ctx.snapshot, ctx.serial, random, false);
    let Some(action_id) = action.get("actionId").and_then(Value::as_str) else {
        return json!({"op": "advance_clock", "ms": 1});
    };
    let step = action_step(action_id, &actor, &input, ctx.serial);
    if slot == 7 && !ctx.snapshot.rows.is_empty() {
        return json!({
            "op": "fork",
            "world": format!("explore-fork-{}", ctx.serial.0),
            "steps": [step]
        });
    }
    step
}

fn idempotency_probe(history: &[&RuntimeValue], step_index: usize) -> Option<Value> {
    let prev = history
        .iter()
        .rev()
        .find(|step| step.get("op").and_then(RuntimeValue::as_str) == Some("action"))?;
    let mut doc = serde_json::to_value(prev).ok()?;
    let obj = doc.as_object_mut()?;
    obj.remove("expect");
    let mutate = step_index.checked_div(8).and_then(|q| q.checked_rem(2)) == Some(1);
    if mutate && let Some(input) = obj.get_mut("input").and_then(Value::as_object_mut) {
        mutate_input_map(input);
    }
    Some(doc)
}

fn mutate_input_map(input: &mut Map<String, Value>) {
    let target_key = input
        .keys()
        .find(|key| !key.ends_with("id") && !key.ends_with("Id"))
        .or_else(|| input.keys().next())
        .cloned();
    let Some(key) = target_key else {
        return;
    };
    let Some(entry) = input.get_mut(&key) else {
        return;
    };
    *entry = match entry {
        Value::Bool(flag) => json!(!*flag),
        Value::Number(num) => num.as_i64().map_or_else(
            || {
                num.as_u64()
                    .map_or_else(|| json!(1), |u| json!(u.saturating_add(1)))
            },
            |i| json!(i.saturating_add(1)),
        ),
        Value::String(text) => json!(format!("{text}-mut")),
        Value::Null | Value::Array(_) | Value::Object(_) => json!("mutated"),
    };
}

fn cross_scope_probe(snapshot: &Snapshot, actors: &[Value], random: &mut Choices) -> Value {
    let outsider = actors
        .iter()
        .find(|actor| array(actor.get("roles")).any(|role| role.as_str() == Some("viewer")))
        .or_else(|| actors.last())
        .cloned()
        .unwrap_or_else(|| json!({"userId": "explore-outsider", "roles": ["viewer"]}));
    let keys: Vec<_> = snapshot.rows.keys().collect();
    if let Some((kind, id)) = random.choose(&keys).copied() {
        return json!({
            "op": "get_object",
            "type": kind,
            "id": id,
            "actor": outsider,
            "org": "explore-other-org",
            "env": "explore-other-env"
        });
    }
    json!({"op": "advance_clock", "ms": 1})
}

fn dual_actors(snapshot: &Snapshot, principals: &[Value]) -> Vec<Value> {
    if !principals.is_empty() {
        return principals.to_vec();
    }
    let mut declared_roles: BTreeSet<_> = roles(snapshot).into_iter().collect();
    if declared_roles.is_empty() {
        declared_roles.extend(["member", "viewer", "owner"]);
    }
    let mut actors = Vec::with_capacity(declared_roles.len().saturating_mul(2));
    for role in declared_roles {
        actors.push(json!({"userId": format!("explore-{role}-a"), "roles": [role]}));
        actors.push(json!({"userId": format!("explore-{role}-b"), "roles": [role]}));
    }
    actors
}

fn promote_actor_roles(actor: &mut Value, snapshot: &Snapshot) {
    let mut all_roles: BTreeSet<String> = roles(snapshot).into_iter().map(str::to_owned).collect();
    all_roles.insert("owner".to_owned());
    for existing in array(actor.get("roles")).filter_map(Value::as_str) {
        all_roles.insert(existing.to_owned());
    }
    if let Some(obj) = actor.as_object_mut() {
        obj.insert("roles".to_owned(), json!(all_roles));
    }
}

fn pick_actor(actors: &[Value], preferred_role: Option<&str>, random: &mut Choices) -> Value {
    preferred_role
        .and_then(|role| {
            actors.iter().find(|candidate| {
                array(candidate.get("roles")).any(|value| value.as_str() == Some(role))
            })
        })
        .or_else(|| random.choose(actors))
        .cloned()
        .unwrap_or_else(|| json!({"userId": "explore-owner-a", "roles": ["owner"]}))
}

fn action_step(
    action_id: &str,
    actor: &Value,
    input: &Map<String, Value>,
    serial: WorldId,
) -> Value {
    json!({
        "op": "action",
        "actionId": action_id,
        "actor": actor,
        "input": input,
        "idempotencyKey": format!("explore-{}", serial.0)
    })
}

fn find_action<'a>(actions: &[&'a Value], action_id: &str) -> Option<&'a Value> {
    actions
        .iter()
        .copied()
        .find(|action| action.get("actionId").and_then(Value::as_str) == Some(action_id))
}

fn find_creator_action<'a>(
    actions: &[&'a Value],
    object_type: Option<&str>,
    action_a: &str,
    action_b: &str,
) -> Option<&'a Value> {
    actions.iter().copied().find(|action| {
        let id = action.get("actionId").and_then(Value::as_str);
        let is_other = id != Some(action_a) && id != Some(action_b);
        let kind_match = object_type.is_none_or(|kind| action_targets_type(action, kind));
        let creates = action
            .pointer("/effectProgram/kind")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.contains("create") || kind.contains("upsert"));
        is_other && kind_match && creates
    })
}

fn action_targets_type(action: &Value, object_type: &str) -> bool {
    action
        .pointer("/effectProgram/objectKind")
        .and_then(Value::as_str)
        == Some(object_type)
        || array(action.get("writes"))
            .any(|write| write.get("entityKind").and_then(Value::as_str) == Some(object_type))
}

fn history_has_action(history: &[&RuntimeValue], action_id: &str) -> bool {
    history
        .iter()
        .any(|step| step.get("actionId").and_then(RuntimeValue::as_str) == Some(action_id))
}

fn reuse_object_id_from_step(
    action: &Value,
    prev: &RuntimeValue,
    created: Option<&str>,
    input: &mut Map<String, Value>,
) {
    let Some(field) = action
        .pointer("/effectProgram/objectIdField")
        .and_then(Value::as_str)
    else {
        return;
    };
    let target = created.map(|id| json!(id)).or_else(|| {
        prev.get("input")
            .and_then(|val| val.get(field))
            .and_then(|val| serde_json::to_value(val).ok())
    });
    if let Some(target) = target {
        input.insert(field.to_owned(), target);
    }
}

fn action_input(
    action: &Value,
    snapshot: &Snapshot,
    serial: WorldId,
    random: &mut Choices,
    prefer_existing: bool,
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
        let id = if prefer_existing {
            ids.first().copied()
        } else if random.choose(&[true, true, false]) == Some(&true) {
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
