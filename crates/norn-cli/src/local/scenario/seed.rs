//! Declarative `seed` scenario step: seeds declared objects (such as foundation
//! `org.OrgUnit`, `gov.Consent`, and `core.TaxonomyTerm` records) through the
//! cell's real governed admission and action execution gates.

mod model;

use std::collections::{BTreeMap, BTreeSet};

use norn_api::actions::ActionQuery;
use norn_api::local_cell::{LocalActor, ScenarioCell};
use norn_api::routes::DefinitionsQuery;
use norn_ir::{PropertyOrigin, RuntimeObject, RuntimeValue};
use serde_json::{Map, Value, json, value::RawValue};

use self::model::{EffectiveTarget, EntityIndex, find_transition_path};
use super::{Scenario, ScenarioStep, StepScope, encode_action_body, step_scope_query};
use crate::cache::sha256_hex;
use crate::local::pack::encode_definitions_change_body;
use crate::local::scenario_assert::{StepExpect, check_action_result};

const SEED_NAMESPACE: &str = "norn_seed";
const SEED_ROLE: &str = "norn_seed";
const SEED_POLICY_ID: &str = "norn_seed.access";
const SEED_POLICY_ARTIFACT_ID: &str = "norn_seed.access.policy";
const SEED_VERSION: &str = "1.0.0";
const SEED_OWNER_ACTOR: &str = "norn-local-owner";

/// One typed link attached atomically when seeding an object.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SeedLink {
    pub(crate) link: String,
    pub(crate) target_type: Option<String>,
    pub(crate) target_id: String,
}

/// Payload for a declarative `"op": "seed"` scenario step.
#[derive(Debug)]
pub(crate) struct SeedStep {
    pub(crate) object_type: String,
    pub(crate) id: Option<String>,
    pub(crate) id_field: Option<String>,
    pub(crate) values: RuntimeObject,
    pub(crate) links: Vec<SeedLink>,
    pub(crate) idempotency_key: Option<String>,
    pub(crate) scope: StepScope,
    pub(crate) expect: StepExpect,
}

/// Stable deduplication key for one synthesized seed action shape.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub(crate) struct SeedTargetKey {
    pub(crate) object_type: String,
    pub(crate) id_field: Option<String>,
    pub(crate) links: Vec<(String, Option<String>)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) string_values: BTreeMap<String, String>,
}

impl SeedStep {
    pub(crate) fn target_key(&self) -> SeedTargetKey {
        let string_values = self
            .values
            .iter()
            .filter_map(|(k, v)| {
                v.as_str()
                    .filter(|s| s.len() <= 128)
                    .map(|s| (k.clone(), s.to_owned()))
            })
            .collect();
        SeedTargetKey {
            object_type: self.object_type.clone(),
            id_field: self.id_field.clone(),
            links: self
                .links
                .iter()
                .map(|link| (link.link.clone(), link.target_type.clone()))
                .collect(),
            string_values,
        }
    }
}

/// Collect the deduplicated set of seed target shapes referenced by `steps`.
pub(crate) fn collect_seed_targets(steps: &[ScenarioStep]) -> Vec<SeedTargetKey> {
    steps
        .iter()
        .filter_map(|step| match step {
            ScenarioStep::Seed(seed) => Some(seed.target_key()),
            ScenarioStep::AdvanceClock { .. }
            | ScenarioStep::Question(_)
            | ScenarioStep::Fork { .. }
            | ScenarioStep::Defs(_)
            | ScenarioStep::Plan(_)
            | ScenarioStep::Apply(_)
            | ScenarioStep::Action(_)
            | ScenarioStep::GetObject(_)
            | ScenarioStep::Reveal(_)
            | ScenarioStep::ListObjects(_)
            | ScenarioStep::RetainFunctionReceipt(_)
            | ScenarioStep::ConnectorFault(_)
            | ScenarioStep::Upload(_)
            | ScenarioStep::Observation { .. }
            | ScenarioStep::AssertQuarantine(_)
            | ScenarioStep::AssertInvariant { .. } => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Deterministic action id for a synthesized seed target shape.
pub(crate) fn seed_action_id(key: &SeedTargetKey) -> String {
    let encoded =
        serde_json::to_string(&(&key.object_type, &key.id_field, &key.links)).unwrap_or_default();
    let digest = sha256_hex(encoded.as_bytes());
    let suffix = digest.get(..12).unwrap_or(&digest);
    format!("{SEED_NAMESPACE}.s_{suffix}")
}

fn seed_transition_action_id(
    object_type: &str,
    id_field: &str,
    lifecycle: &str,
    transition: &str,
) -> String {
    let encoded =
        serde_json::to_string(&("transition", object_type, id_field, lifecycle, transition))
            .unwrap_or_default();
    let digest = sha256_hex(encoded.as_bytes());
    let suffix = digest.get(..12).unwrap_or(&digest);
    format!("{SEED_NAMESPACE}.t_{suffix}")
}

fn has_key<T: Ord + std::borrow::Borrow<str>>(set: &BTreeSet<T>, key: &str) -> bool {
    set.contains(key)
}

enum SeedWriteMode {
    Upsert,
    CreateOnly,
}

struct SeedActionParts {
    id_field: String,
    id_schema: Value,
    input_props: Map<String, Value>,
    required: Vec<Value>,
    derive: Vec<Value>,
    slice: Vec<Value>,
    create_links: Vec<Value>,
    preconditions: Vec<Value>,
    resolved_targets: Vec<String>,
    write_mode: SeedWriteMode,
    unit_deps: Vec<(String, String)>,
}

fn stamp_core_program(root: &str, field: &str, ty: &Value) -> Value {
    json!({
        "params": [],
        "body": {
            "lets": [
                {
                    "id": 0,
                    "ty": { "kind": "record", "members": { field: ty } },
                    "op": { "kind": "read", "path": { "alias": "self", "property": root } }
                },
                {
                    "id": 1,
                    "ty": ty,
                    "op": { "kind": "field", "record": 0, "field": field }
                }
            ],
            "result": 1
        }
    })
}

fn is_reversal_false_program() -> Value {
    json!({
        "params": [],
        "body": {
            "lets": [
                {
                    "id": 0,
                    "ty": { "kind": "bool" },
                    "op": { "kind": "read", "path": { "alias": "input", "property": "is_reversal" } }
                },
                {
                    "id": 1,
                    "ty": { "kind": "bool" },
                    "op": { "kind": "const", "value": { "kind": "bool", "value": false } }
                },
                {
                    "id": 2,
                    "ty": { "kind": "bool" },
                    "op": { "kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1 }
                }
            ],
            "result": 2
        }
    })
}

fn server_derived_expression(index: &EntityIndex, prop: &norn_ir::Property) -> Option<Value> {
    let text_ty = json!({ "kind": "text", "maxBytes": 256 });
    match prop.origin {
        Some(PropertyOrigin::Actor) => Some(stamp_core_program("actor", "subjectId", &text_ty)),
        Some(PropertyOrigin::Clock) => Some(if index.property_is_integer(prop) {
            stamp_core_program(
                "clock",
                "nowMillis",
                &json!({ "kind": "int", "lo": 0, "hi": 9_007_199_254_740_991_i64 }),
            )
        } else if index.property_is_timestamp(prop) {
            stamp_core_program("clock", "nowIso", &json!({ "kind": "instant" }))
        } else {
            stamp_core_program("clock", "nowIso", &text_ty)
        }),
        None | Some(PropertyOrigin::Caller) if prop.protected && index.property_is_text(prop) => {
            Some(stamp_core_program("actor", "subjectId", &text_ty))
        }
        _ => None,
    }
}

fn collect_seed_parts(
    index: &EntityIndex,
    key: &SeedTargetKey,
    effective: &EffectiveTarget,
    slice_types: &mut BTreeSet<String>,
) -> Result<SeedActionParts, String> {
    let id_field = key
        .id_field
        .clone()
        .unwrap_or_else(|| effective.default_id_field.clone());

    let mut input_props = Map::new();
    let mut derive = Vec::new();
    let mut has_included_immutable_after_create = false;
    let mut has_included_ucum = false;
    for (prop_id, prop) in &effective.properties {
        if effective.lifecycles.contains_key(prop_id.as_str()) || prop.computed.is_some() {
            continue;
        }
        if let Some(expr) = server_derived_expression(index, prop) {
            if prop.protected || has_key(&effective.immutable_after_create_props, prop_id) {
                has_included_immutable_after_create = true;
            }
            input_props.insert(prop_id.clone(), index.property_schema(prop));
            derive.push(json!({
                "field": prop_id,
                "expression": expr,
                "inputRequired": false,
            }));
            continue;
        }
        if prop.protected
            || matches!(
                prop.origin,
                Some(PropertyOrigin::Receipt | PropertyOrigin::Derived | PropertyOrigin::Default)
            )
        {
            continue;
        }
        if has_key(&effective.immutable_after_create_props, prop_id) {
            has_included_immutable_after_create = true;
        }
        if index.property_uses_ucum(prop) {
            has_included_ucum = true;
        }
        input_props.insert(prop_id.clone(), index.property_schema(prop));
    }
    let id_schema = input_props
        .entry(id_field.clone())
        .or_insert_with(|| json!({ "type": "string" }))
        .clone();

    let mut required = vec![Value::String(id_field.clone())];
    let mut slice = Vec::new();
    let mut create_links = Vec::new();
    let mut resolved_targets = Vec::with_capacity(key.links.len());
    for (idx, (link_name, explicit_target)) in key.links.iter().enumerate() {
        let target_type = match explicit_target {
            Some(target) => target.clone(),
            None => effective.links.get(link_name).cloned().ok_or_else(|| {
                format!(
                    "seed step for `{}` references unknown link `{link_name}` (provide `targetType` or declare the link on `{}`)",
                    key.object_type, key.object_type
                )
            })?,
        };
        let link_field = format!("norn_seed_link_{idx}");
        input_props.insert(link_field.clone(), json!({ "type": "string" }));
        required.push(Value::String(link_field.clone()));
        slice.push(json!({
            "name": format!("seed_link_{idx}"),
            "objectType": target_type,
            "key": { "property": { "from": "input", "property": link_field } }
        }));
        create_links.push(json!({
            "link": link_name,
            "targetType": target_type,
            "targetIdField": link_field
        }));
        slice_types.insert(target_type.clone());
        resolved_targets.push(target_type);
    }

    let has_reverses_link = key.links.iter().any(|(name, _)| name == "reverses");
    let mut preconditions = Vec::new();
    if effective.is_reversible_event()
        && input_props.contains_key("is_reversal")
        && !has_reverses_link
    {
        input_props.insert("is_reversal".to_owned(), json!({ "type": "boolean" }));
        if !required.iter().any(|v| v.as_str() == Some("is_reversal")) {
            required.push(Value::String("is_reversal".to_owned()));
        }
        preconditions.push(is_reversal_false_program());
    }

    let write_mode =
        if effective.immutable || has_included_immutable_after_create || !create_links.is_empty() {
            SeedWriteMode::CreateOnly
        } else {
            SeedWriteMode::Upsert
        };
    let mut unit_deps = Vec::new();
    if has_included_ucum {
        unit_deps.push(("core.units".to_owned(), "1.0.0".to_owned()));
        unit_deps.extend(effective.unit_deps.iter().cloned());
    }
    Ok(SeedActionParts {
        id_field,
        id_schema,
        input_props,
        required,
        derive,
        slice,
        create_links,
        preconditions,
        resolved_targets,
        write_mode,
        unit_deps,
    })
}

fn seed_action_dependencies(
    index: &EntityIndex,
    effective: &EffectiveTarget,
    resolved_targets: &[String],
    unit_deps: Vec<(String, String)>,
) -> Vec<Value> {
    let mut dep_keys: BTreeSet<(String, String, &str)> = BTreeSet::new();
    dep_keys.insert((
        effective.entity_artifact_id.clone(),
        effective.entity_version.clone(),
        "entity",
    ));
    for target_type in resolved_targets {
        if let Some(indexed) = index.object_types.get(target_type.as_str()) {
            dep_keys.insert((
                indexed.artifact_id.clone(),
                indexed.version.clone(),
                "entity",
            ));
        } else if let Some(indexed) = index.interfaces.get(target_type.as_str()) {
            dep_keys.insert((
                indexed.artifact_id.clone(),
                indexed.version.clone(),
                "entity",
            ));
        }
    }
    for (art_id, ver) in unit_deps {
        dep_keys.insert((art_id, ver, "entity"));
    }
    dep_keys
        .into_iter()
        .map(|(artifact_id, version, kind)| {
            json!({ "artifactId": artifact_id, "version": version, "kind": kind, "required": true })
        })
        .collect()
}

fn wrap_seed_envelope(
    org: &str,
    env: &str,
    action_id: &str,
    title: String,
    dependencies: Vec<Value>,
    payload: Value,
) -> Result<Box<RawValue>, String> {
    let mut envelope = json!({
        "irVersion": "0.1",
        "artifactId": format!("{action_id}.action"),
        "kind": "action",
        "namespace": SEED_NAMESPACE,
        "version": SEED_VERSION,
        "lifecycle": "draft",
        "scope": { "orgId": org, "environmentId": env },
        "provenance": { "source": "system" },
    });
    if let Some(obj) = envelope.as_object_mut() {
        obj.insert("name".to_owned(), Value::String(title));
        obj.insert("dependencies".to_owned(), Value::Array(dependencies));
        obj.insert("payload".to_owned(), payload);
    }
    to_raw_value(&envelope)
}

fn build_seed_action(
    org: &str,
    env: &str,
    index: &EntityIndex,
    key: &SeedTargetKey,
    effective: &EffectiveTarget,
    slice_types: &mut BTreeSet<String>,
) -> Result<(String, Box<RawValue>), String> {
    let action_id = seed_action_id(key);
    let parts = collect_seed_parts(index, key, effective, slice_types)?;
    let mut effect = json!({
        "kind": "upsert_input_object",
        "objectKind": key.object_type,
        "objectIdField": parts.id_field,
        "entityArtifactId": effective.entity_artifact_id,
        "entityArtifactVersion": effective.entity_version,
    });
    let writes = match parts.write_mode {
        SeedWriteMode::CreateOnly => {
            if let Some(obj) = effect.as_object_mut() {
                obj.insert("writeMode".to_owned(), json!({ "kind": "create_only" }));
            }
            vec![json!({ "entityKind": key.object_type, "change": "created" })]
        }
        SeedWriteMode::Upsert => vec![
            json!({ "entityKind": key.object_type, "change": "created" }),
            json!({ "entityKind": key.object_type, "change": "modified" }),
        ],
    };
    let mut output_props = Map::new();
    output_props.insert(parts.id_field.clone(), parts.id_schema);
    let mut payload = json!({
        "actionId": action_id,
        "title": format!("Seed {}", key.object_type),
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": parts.required,
            "properties": parts.input_props,
        },
        "outputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": [parts.id_field],
            "properties": output_props,
        },
        "writes": writes,
        "effectProgram": effect,
        "access": { "artifactId": SEED_POLICY_ARTIFACT_ID, "version": SEED_VERSION },
    });
    if let Some(obj) = payload.as_object_mut() {
        if !parts.derive.is_empty() {
            obj.insert("derive".to_owned(), Value::Array(parts.derive));
        }
        if !parts.slice.is_empty() {
            obj.insert("slice".to_owned(), Value::Array(parts.slice));
        }
        if !parts.create_links.is_empty() {
            obj.insert("createLinks".to_owned(), Value::Array(parts.create_links));
        }
        if !parts.preconditions.is_empty() {
            obj.insert("preconditions".to_owned(), json!(parts.preconditions));
        }
    }
    let deps = seed_action_dependencies(index, effective, &parts.resolved_targets, parts.unit_deps);
    let raw = wrap_seed_envelope(
        org,
        env,
        &action_id,
        format!("Seed {}", key.object_type),
        deps,
        payload,
    )?;
    Ok((action_id, raw))
}

#[expect(
    clippy::too_many_arguments,
    reason = "transition synthesis requires scope, entity target, id field, and lifecycle edge"
)]
fn build_seed_transition_action(
    org: &str,
    env: &str,
    index: &EntityIndex,
    object_type: &str,
    id_field: &str,
    effective: &EffectiveTarget,
    lifecycle: &str,
    transition: &str,
) -> Result<(String, Box<RawValue>), String> {
    let action_id = seed_transition_action_id(object_type, id_field, lifecycle, transition);
    let id_schema = effective
        .properties
        .get(id_field)
        .map_or_else(|| json!({ "type": "string" }), |p| index.property_schema(p));
    let mut id_props = Map::new();
    id_props.insert(id_field.to_owned(), id_schema);
    let title = format!("Seed {object_type} {lifecycle}.{transition}");
    let mut payload = json!({
        "actionId": action_id,
        "title": title,
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": [id_field],
            "properties": id_props,
        },
        "outputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": [id_field],
            "properties": id_props,
        },
        "writes": [{ "entityKind": object_type, "change": "modified" }],
        "effectProgram": {
            "kind": "fire_transition",
            "objectKind": object_type,
            "objectIdField": id_field,
            "entityArtifactId": effective.entity_artifact_id,
            "entityArtifactVersion": effective.entity_version,
            "lifecycle": lifecycle,
            "transition": transition,
        },
        "access": { "artifactId": SEED_POLICY_ARTIFACT_ID, "version": SEED_VERSION },
    });
    let independent_of = index.transition_independent_of(effective, lifecycle, transition);
    if !independent_of.is_empty()
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("independentOf".to_owned(), json!(independent_of));
    }
    let deps = seed_action_dependencies(index, effective, &[], Vec::new());
    let raw = wrap_seed_envelope(org, env, &action_id, title, deps, payload)?;
    Ok((action_id, raw))
}

/// Synthesize governed upsert actions, transition actions, and a dedicated `norn_seed`
/// access policy for all `targets` whose `ObjectType` exists in `base_artifacts` or `app_artifacts`.
pub(crate) fn synthesize_seed_artifacts(
    org: &str,
    env: &str,
    base_artifacts: &[Box<RawValue>],
    app_artifacts: &[Box<RawValue>],
    targets: &[SeedTargetKey],
) -> Result<Vec<Box<RawValue>>, String> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let index = EntityIndex::from_raw_artifacts(base_artifacts.iter().chain(app_artifacts.iter()));
    let mut actions = Vec::new();
    let mut seen_actions: BTreeSet<String> = BTreeSet::new();
    let mut actions_by_type: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut slice_types: BTreeSet<String> = BTreeSet::new();

    for key in targets {
        let Some(effective) = index.effective_target(&key.object_type) else {
            continue;
        };
        let upsert_id = seed_action_id(key);
        if seen_actions.insert(upsert_id) {
            let (action_id, raw) =
                build_seed_action(org, env, &index, key, &effective, &mut slice_types)?;
            actions.push(raw);
            actions_by_type
                .entry(key.object_type.clone())
                .or_default()
                .push(action_id);
        }
        let id_field = key
            .id_field
            .as_deref()
            .unwrap_or(effective.default_id_field.as_str());
        for prop in effective.ordered_lifecycle_props() {
            let Some(lc) = effective.lifecycles.get(prop) else {
                continue;
            };
            let Some(target_state) = key.string_values.get(prop) else {
                continue;
            };
            let hops = find_transition_path(
                &key.object_type,
                lc,
                effective.lifecycle_default_state(prop),
                target_state,
            )?;
            for tr_id in hops {
                let tr_action_id =
                    seed_transition_action_id(&key.object_type, id_field, prop, &tr_id);
                if seen_actions.insert(tr_action_id) {
                    let (aid, raw) = build_seed_transition_action(
                        org,
                        env,
                        &index,
                        &key.object_type,
                        id_field,
                        &effective,
                        prop,
                        &tr_id,
                    )?;
                    actions.push(raw);
                    actions_by_type
                        .entry(key.object_type.clone())
                        .or_default()
                        .push(aid);
                }
            }
        }
    }

    if actions.is_empty() {
        return Ok(Vec::new());
    }

    let mut rules = Vec::new();
    for (idx, (object_type, action_ids)) in actions_by_type.into_iter().enumerate() {
        rules.push(json!({
            "ruleId": format!("seed_write_{idx}"),
            "resourceType": object_type,
            "actions": action_ids,
            "scope": { "dimensions": ["org", "environment"] },
            "allOf": [{ "role": { "anyOf": [SEED_ROLE] } }],
        }));
    }
    for (idx, target_type) in slice_types.into_iter().enumerate() {
        rules.push(json!({
            "ruleId": format!("seed_slice_{idx}"),
            "resourceType": target_type,
            "actions": ["norn.read.slice"],
            "scope": { "dimensions": ["org", "environment"] },
            "allOf": [{ "role": { "anyOf": [SEED_ROLE] } }],
        }));
    }
    let policy = json!({
        "irVersion": "0.1",
        "artifactId": SEED_POLICY_ARTIFACT_ID,
        "kind": "policy",
        "namespace": SEED_NAMESPACE,
        "name": "Scenario seed authority",
        "version": SEED_VERSION,
        "lifecycle": "draft",
        "scope": { "orgId": org, "environmentId": env },
        "dependencies": [],
        "provenance": { "source": "system" },
        "payload": {
            "accessVersion": "0.1",
            "policyId": SEED_POLICY_ID,
            "rules": rules,
        },
    });
    actions.push(to_raw_value(&policy)?);
    Ok(actions)
}

fn to_raw_value(value: &Value) -> Result<Box<RawValue>, String> {
    let text = serde_json::to_string(value).map_err(|err| err.to_string())?;
    RawValue::from_string(text).map_err(|err| err.to_string())
}

struct PreparedSeed {
    id_field: String,
    lifecycle_props: BTreeSet<String>,
    server_derived_props: BTreeSet<String>,
    transition_action_ids: Vec<String>,
    default_is_reversal: Option<bool>,
}

/// Execute one `"op": "seed"` step through the cell's governed action gate.
pub(super) fn run_seed_step(
    cell: &ScenarioCell,
    scenario: &Scenario,
    step: &SeedStep,
    step_idx: usize,
) -> Result<Result<(), String>, String> {
    let sq = step_scope_query(scenario, &step.scope);
    if let Some(seeded) = seed_v2_object(cell, &sq, step)? {
        return Ok(check_seeded(seeded, &step.expect));
    }
    let key = step.target_key();
    let action_id = seed_action_id(&key);
    let prepared = match prepare_seed_call(cell, scenario, &sq, step, &action_id)? {
        Ok(prepared) => prepared,
        Err(refusal) => return Ok(check_action_result(Err(refusal), &step.expect)),
    };
    let (input, id_value) = build_seed_input(step, &prepared)?;
    let idem_key = step
        .idempotency_key
        .clone()
        .unwrap_or_else(|| format!("__norn_seed:{step_idx}:{}", step.object_type));
    let body = encode_action_body(&input, &idem_key)?;
    let query = ActionQuery {
        org_id: sq.org_id,
        environment_id: sq.environment_id,
        version: None,
    };
    let actor = LocalActor::new(SEED_ROLE, vec![SEED_ROLE.to_owned()]);
    let mut outcome = cell.call_action(&query, Some(&actor), &action_id, &body);
    if !prepared.transition_action_ids.is_empty() && outcome.is_ok() {
        for (hop_idx, tr_action_id) in prepared.transition_action_ids.iter().enumerate() {
            let mut tr_input = RuntimeObject::new();
            tr_input.insert(prepared.id_field.clone(), id_value.clone());
            let tr_body = encode_action_body(
                &RuntimeValue::Object(tr_input),
                &format!("{idem_key}:tr:{hop_idx}"),
            )?;
            let tr_actor = LocalActor::new(
                format!("{SEED_ROLE}:tr:{hop_idx}"),
                vec![SEED_ROLE.to_owned()],
            );
            outcome = cell.call_action(&query, Some(&tr_actor), tr_action_id, &tr_body);
            if outcome.is_err() {
                break;
            }
        }
    }
    Ok(check_action_result(outcome, &step.expect))
}

/// Seed an object of a v2 type straight into the cell, or `None` for a type
/// without a v2 declaration.
fn seed_v2_object(
    cell: &ScenarioCell,
    sq: &norn_api::scope::ScopeQuery,
    step: &SeedStep,
) -> Result<Option<Result<(), norn_api::refusal::Refusal>>, String> {
    let defs_query = DefinitionsQuery {
        org_id: sq.org_id.clone(),
        environment_id: sq.environment_id.clone(),
        version: None,
    };
    let owner = LocalActor::owner(SEED_OWNER_ACTOR);
    let Ok(defs) = cell.get_defs(&defs_query, Some(&owner)) else {
        return Ok(None);
    };
    let entity = defs.artifacts.iter().find_map(|raw| {
        let artifact: Value = serde_json::from_str(raw.get()).ok()?;
        let object = artifact.pointer("/payload/objectType")?;
        (artifact.get("kind")? == "entity"
            && object.get("name")? == step.object_type.as_str()
            && artifact
                .pointer("/payload/extensions/norn.v2~11.0.0")
                .is_some())
        .then(|| object.clone())
    });
    let Some(object) = entity else {
        return Ok(None);
    };
    let id = step
        .id
        .clone()
        .ok_or_else(|| format!("seed of v2 type {} needs an id", step.object_type))?;
    let declared: BTreeMap<&str, &str> = object
        .get("links")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|link| Some((link.get("id")?.as_str()?, link.get("target")?.as_str()?)))
        .collect();
    let links = step
        .links
        .iter()
        .map(|link| {
            let target = link
                .target_type
                .clone()
                .or_else(|| declared.get(link.link.as_str()).map(|&t| t.to_owned()));
            target
                .map(|target| (link.link.clone(), target, link.target_id.clone()))
                .ok_or_else(|| format!("seed link {} has no target type", link.link))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let key = (step.object_type.as_str(), id.as_str());
    Ok(Some(cell.seed_object(key, step.values.clone(), links)))
}

fn check_seeded(
    seeded: Result<(), norn_api::refusal::Refusal>,
    expect: &StepExpect,
) -> Result<(), String> {
    match (seeded, expect.status.ok) {
        (Ok(()), Some(false)) => Err("expected the seed to be refused".to_owned()),
        (Err(refusal), None | Some(true)) => Err(crate::local::format_refusal(&refusal)),
        (Ok(()), None | Some(true)) | (Err(_), Some(false)) => Ok(()),
    }
}

fn prepare_seed_call(
    cell: &ScenarioCell,
    scenario: &Scenario,
    sq: &norn_api::scope::ScopeQuery,
    step: &SeedStep,
    action_id: &str,
) -> Result<Result<PreparedSeed, norn_api::refusal::Refusal>, String> {
    let owner = LocalActor::owner(SEED_OWNER_ACTOR);
    let defs_query = DefinitionsQuery {
        org_id: sq.org_id.clone(),
        environment_id: sq.environment_id.clone(),
        version: None,
    };
    let defs = match cell.get_defs(&defs_query, Some(&owner)) {
        Ok(defs) => defs,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let index = EntityIndex::from_raw_artifacts(defs.artifacts.iter());
    let effective = index.effective_target(&step.object_type);
    let id_field = step.id_field.clone().unwrap_or_else(|| {
        effective
            .as_ref()
            .map_or_else(|| "id".to_owned(), |target| target.default_id_field.clone())
    });
    let mut lifecycle_props = BTreeSet::new();
    let mut server_derived_props = BTreeSet::new();
    let mut transition_action_ids = Vec::new();
    let mut default_is_reversal = None;
    if let Some(target) = &effective {
        for (prop_id, prop) in &target.properties {
            if server_derived_expression(&index, prop).is_some() {
                server_derived_props.insert(prop_id.clone());
            }
        }
        for prop in target.ordered_lifecycle_props() {
            let Some(lc) = target.lifecycles.get(prop) else {
                continue;
            };
            lifecycle_props.insert(prop.clone());
            let Some(val) = step.values.get(prop) else {
                continue;
            };
            let target_state = val.as_str().ok_or_else(|| {
                format!(
                    "seed step for `{}`: lifecycle property `{prop}` must be a string",
                    step.object_type
                )
            })?;
            let hops = find_transition_path(
                &step.object_type,
                lc,
                target.lifecycle_default_state(prop),
                target_state,
            )?;
            for tr_id in hops {
                transition_action_ids.push(seed_transition_action_id(
                    &step.object_type,
                    &id_field,
                    prop,
                    &tr_id,
                ));
            }
        }
        if target.is_reversible_event() && target.properties.contains_key("is_reversal") {
            let has_reverses = step.links.iter().any(|l| l.link == "reverses");
            default_is_reversal = Some(has_reverses);
        }
    }
    let mut needed: BTreeSet<String> = transition_action_ids
        .iter()
        .map(|id| format!("{id}.action"))
        .collect();
    needed.insert(format!("{action_id}.action"));
    let installed: BTreeSet<String> = defs
        .artifacts
        .iter()
        .filter_map(|raw| {
            serde_json::from_str::<Value>(raw.get()).ok().and_then(|v| {
                v.get("artifactId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        })
        .collect();
    let prepared = PreparedSeed {
        id_field,
        lifecycle_props,
        server_derived_props,
        transition_action_ids,
        default_is_reversal,
    };
    if needed.is_subset(&installed) {
        return Ok(Ok(prepared));
    }
    let base_ids: BTreeSet<&str> = defs.base_artifact_ids.iter().map(String::as_str).collect();
    let mut base_artifacts = Vec::new();
    let mut app_artifacts = Vec::new();
    let seed_prefix = format!("{SEED_NAMESPACE}.");
    for raw in defs.artifacts {
        let id = serde_json::from_str::<Value>(raw.get()).ok().and_then(|v| {
            v.get("artifactId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        if id.as_deref().is_some_and(|id| has_key(&base_ids, id)) {
            base_artifacts.push(raw);
        } else if !id.as_deref().is_some_and(|id| id.starts_with(&seed_prefix)) {
            app_artifacts.push(raw);
        }
    }
    let targets = collect_seed_targets(&scenario.steps);
    let synthesized = synthesize_seed_artifacts(
        sq.org_id.as_deref().unwrap_or("local"),
        sq.environment_id.as_deref().unwrap_or("dev"),
        &base_artifacts,
        &app_artifacts,
        &targets,
    )?;
    if !synthesized.is_empty() {
        app_artifacts.extend(synthesized);
        let body = encode_definitions_change_body(&app_artifacts, Some(defs.version));
        if let Err(refusal) = cell.apply_definitions(sq, Some(&owner), &body) {
            return Ok(Err(refusal));
        }
    }
    Ok(Ok(prepared))
}

fn build_seed_input(
    step: &SeedStep,
    prepared: &PreparedSeed,
) -> Result<(RuntimeValue, RuntimeValue), String> {
    let id_field = &prepared.id_field;
    let mut input = step.values.clone();
    for prop in prepared
        .lifecycle_props
        .iter()
        .chain(prepared.server_derived_props.iter())
    {
        input.remove(prop);
    }
    if let Some(rev) = prepared.default_is_reversal {
        input
            .entry("is_reversal".to_owned())
            .or_insert(RuntimeValue::Bool(rev));
    }
    if let Some(id) = &step.id {
        if let Some(existing) = input.get(id_field) {
            if existing.as_str() != Some(id.as_str()) {
                return Err(format!(
                    "seed step specifies id `{id}` which conflicts with values.{id_field}"
                ));
            }
        } else {
            input.insert(id_field.clone(), RuntimeValue::String(id.clone()));
        }
    } else if !input.contains_key(id_field) {
        return Err(format!(
            "seed step for `{}` requires `id` or `values.{id_field}`",
            step.object_type
        ));
    }
    let id_value = input
        .get(id_field)
        .cloned()
        .ok_or_else(|| format!("seed step missing `{id_field}`"))?;
    for (idx, link) in step.links.iter().enumerate() {
        input.insert(
            format!("norn_seed_link_{idx}"),
            RuntimeValue::String(link.target_id.clone()),
        );
    }
    Ok((RuntimeValue::Object(input), id_value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::scenario_parse::parse_step;
    use norn_testkit::hegel::generators as gs;
    use std::path::Path;

    fn ent(id: &str, deps: &str, p: &str) -> Box<RawValue> {
        let s = format!(
            r#"{{"irVersion":"0.1","artifactId":"{id}","kind":"entity","namespace":"demo","name":"{id}","version":"1.0.0","lifecycle":"active","scope":{{}},"dependencies":{deps},"provenance":{{"source":"system"}},"payload":{p}}}"#
        );
        RawValue::from_string(s).expect("raw entity")
    }

    fn key(ty: &str, links: &[(&str, Option<&str>)], values: &[(&str, &str)]) -> SeedTargetKey {
        SeedTargetKey {
            object_type: ty.to_owned(),
            id_field: None,
            links: links
                .iter()
                .map(|(l, t)| ((*l).to_owned(), t.map(str::to_owned)))
                .collect(),
            string_values: values
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    fn synth(arts: &[Box<RawValue>], key: SeedTargetKey) -> Result<Vec<Value>, String> {
        let out = synthesize_seed_artifacts("org", "dev", arts, &[], &[key])?;
        Ok(out
            .iter()
            .map(|raw| serde_json::from_str(raw.get()).unwrap())
            .collect())
    }

    fn shape(action: &Value) -> (bool, usize, Vec<&str>) {
        let create_only = action["payload"]["effectProgram"]["writeMode"]["kind"] == "create_only";
        let mut deps: Vec<&str> = action["dependencies"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["artifactId"].as_str())
            .collect();
        deps.sort_unstable();
        (
            create_only,
            action["payload"]["writes"].as_array().unwrap().len(),
            deps,
        )
    }

    #[test]
    fn seed_synthesis_immutable_links_and_ucum() {
        crate::test_support::assert_hegel(8, |tc| {
            let imm = tc.draw(gs::from_regex("f[a-z]{3,7}").fullmatch(true));
            let link_id = tc.draw(gs::from_regex("l[a-z]{3,7}").fullmatch(true));
            let missing = tc.draw(gs::from_regex("m[a-z]{3,7}").fullmatch(true));
            let unit = tc.draw(gs::from_regex("g|kg|m|s").fullmatch(true));
            let p_if = r#"{"entityVersion":"2.0","interface":{"name":"demo.Party","properties":[{"id":"id","type":{"kind":"text"}}]}}"#;
            let p_pa = json!({"entityVersion":"2.0","objectType":{"name":"demo.Parent","properties":[{"id":"id","type":{"kind":"text"}},{"id":imm,"immutableAfterCreate":true,"type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["id"]}]}}).to_string();
            let p_pl = r#"{"entityVersion":"2.0","objectType":{"name":"demo.Plain","properties":[{"id":"id","type":{"kind":"text"}},{"id":"title","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["id"]}]}}"#;
            let p_ch = json!({"entityVersion":"2.0","objectType":{"name":"demo.Child","extends":"demo.Parent","properties":[{"id":"mass","type":{"kind":"decimal","scale":3,"unit":{"system":"ucum","code":unit}}}],"links":[{"id":link_id,"target":"demo.Party","cardinality":{"to":"one","from":"many","required":true}}]}}).to_string();
            let u_dep = r#"[{"artifactId":"units.custom.UnitDefinition.entity","version":"1.0.0","kind":"entity","required":true}]"#;
            let arts = vec![
                ent("demo.Party.interface", "[]", p_if),
                ent("demo.Parent.entity", "[]", &p_pa),
                ent("demo.Plain.entity", "[]", p_pl),
                ent("demo.Child.entity", u_dep, &p_ch),
            ];
            let plain = synth(&arts, key("demo.Plain", &[], &[]))?;
            assert_eq!(shape(&plain[0]), (false, 2, vec!["demo.Plain.entity"]));
            let parent = synth(&arts, key("demo.Parent", &[], &[]))?;
            assert_eq!(shape(&parent[0]), (true, 1, vec!["demo.Parent.entity"]));
            let child = synth(&arts, key("demo.Child", &[(&link_id, None)], &[]))?;
            assert_eq!(
                shape(&child[0]),
                (
                    true,
                    1,
                    vec![
                        "core.units",
                        "demo.Child.entity",
                        "demo.Party.interface",
                        "units.custom.UnitDefinition.entity"
                    ]
                )
            );
            let payload = &child[0]["payload"];
            assert_eq!(
                [
                    &payload["createLinks"][0]["targetType"],
                    &payload["slice"][0]["objectType"]
                ],
                ["demo.Party"; 2]
            );
            assert!(synth(&arts, key("demo.Plain", &[(&missing, None)], &[])).is_err());
            Ok(())
        });
    }

    #[test]
    fn seed_synthesis_lifecycle_and_reversible_event() {
        crate::test_support::assert_hegel(8, |tc| {
            let orphan = tc.draw(gs::from_regex("z[a-z]{3,8}").fullmatch(true));
            let s0 = tc.draw(gs::from_regex("draft|new").fullmatch(true));
            let s1 = tc.draw(gs::from_regex("approved|reviewed").fullmatch(true));
            let s2 = tc.draw(gs::from_regex("fulfilled|closed").fullmatch(true));
            let p_ord = r#"{"entityVersion":"2.0","objectType":{"name":"demo.Order","properties":[{"id":"id","type":{"kind":"text"}},{"id":"created_by","origin":"actor","protected":true,"type":{"kind":"text"}},{"id":"created_at","origin":"clock","type":{"kind":"text"}},{"id":"approval","type":{"kind":"enum","values":[{"value":"pending"},{"value":"ok"}]},"default":"pending"},{"id":"status","type":{"kind":"enum","values":[{"value":"S0"},{"value":"S1"},{"value":"S2"},{"value":"ORPHAN"}]},"default":"S0"}],"identity":[{"name":"primary","properties":["id"]}],"lifecycles":[{"property":"status","initial":["S0"],"transitions":[{"id":"approve","from":["S0"],"to":"S1","guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"enum","values":["ok","pending"]},"op":{"kind":"read","path":{"alias":"self","property":"approval"}}},{"id":1,"ty":{"kind":"enum","values":["ok","pending"]},"op":{"kind":"const","value":{"kind":"enum","value":"ok"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}]},{"id":"fulfill","from":["S1"],"to":"S2"}]},{"property":"approval","initial":["pending"],"transitions":[{"id":"clear","from":["pending"],"to":"ok"}]}]}}"#;
            let p_ord = p_ord
                .replace("S0", &s0)
                .replace("S1", &s1)
                .replace("S2", &s2)
                .replace("ORPHAN", &orphan);
            let a_ind = RawValue::from_string(r#"{"irVersion":"0.1","artifactId":"demo.approve.action","kind":"action","namespace":"demo","name":"approve","version":"1.0.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"actionId":"demo.approve","title":"Approve","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]},"outputSchema":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]},"writes":[{"entityKind":"demo.Order","change":"modified"}],"independentOf":["created_by"],"effectProgram":{"kind":"fire_transition","objectKind":"demo.Order","objectIdField":"id","entityArtifactId":"demo.Order.entity","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"approve"},"access":{"artifactId":"demo.access","version":"1.0.0"}}}"#.to_owned()).expect("raw action");
            let p_rev = r#"{"entityVersion":"2.0","interface":{"name":"core.ReversibleEvent","properties":[{"id":"is_reversal","type":{"kind":"boolean"}}],"links":[{"id":"reverses","target":"core.ReversibleEvent","cardinality":{"to":"one","from":"many","required":false}}]}}"#;
            let p_evt = r#"{"entityVersion":"2.0","objectType":{"name":"demo.Evt","immutable":true,"implements":["core.ReversibleEvent"],"properties":[{"id":"id","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["id"]}]}}"#;
            let arts = vec![
                ent("demo.Order.entity", "[]", &p_ord),
                a_ind,
                ent("core.ReversibleEvent.interface", "[]", p_rev),
                ent("demo.Evt.entity", "[]", p_evt),
            ];
            let order = |values: &[(&str, &str)]| synth(&arts, key("demo.Order", &[], values));
            let fulfilled = order(&[("status", &s2), ("approval", "ok")])?;
            let tx = json!({"kind": "text", "maxBytes": 256});
            let derive = json!([
                {"field": "created_at", "expression": stamp_core_program("clock", "nowIso", &tx), "inputRequired": false},
                {"field": "created_by", "expression": stamp_core_program("actor", "subjectId", &tx), "inputRequired": false}
            ]);
            for upsert in [&order(&[("status", &s0)])?[0], &fulfilled[0]] {
                assert_eq!(
                    (
                        &upsert["payload"]["derive"],
                        &upsert["payload"]["effectProgram"]["writeMode"]["kind"]
                    ),
                    (&derive, &json!("create_only"))
                );
            }
            let hops: Vec<&Value> = fulfilled[1..=3]
                .iter()
                .map(|a| &a["payload"]["effectProgram"]["transition"])
                .collect();
            assert_eq!(hops, ["clear", "approve", "fulfill"]);
            assert_eq!(
                fulfilled[2]["payload"]["independentOf"],
                json!(["created_by"])
            );
            assert!(order(&[("status", &orphan)]).is_err_and(|msg| msg.contains(&orphan)));
            let event = |links: &[(&str, Option<&str>)]| {
                synth(&arts, key("demo.Evt", links, &[])).map(|out| out[0]["payload"].clone())
            };
            let plain = event(&[])?;
            assert_eq!(
                (
                    &plain["preconditions"],
                    &plain["inputSchema"]["properties"]["is_reversal"]
                ),
                (
                    &json!([is_reversal_false_program()]),
                    &json!({"type": "boolean"})
                )
            );
            assert!(
                plain["inputSchema"]["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == "is_reversal")
            );
            let reversal = event(&[("reverses", None)])?;
            assert!(
                reversal.get("preconditions").is_none()
                    && reversal["createLinks"][0]["link"] == "reverses"
            );
            Ok(())
        });
    }

    #[test]
    fn seed_links_parse_alike_from_arrays_and_shorthand_maps() {
        crate::test_support::assert_hegel(32, |tc| {
            let names = tc.draw(
                gs::btree_sets(gs::from_regex("[a-z]{2,6}"))
                    .min_size(1)
                    .max_size(3),
            );
            let typed = tc.draw(gs::booleans());
            let (mut array, mut map, mut want) = (Vec::new(), serde_json::Map::new(), Vec::new());
            for name in &names {
                let ids: Vec<String> = tc
                    .draw(
                        gs::btree_sets(gs::from_regex("[a-z0-9]{1,6}"))
                            .min_size(1)
                            .max_size(3),
                    )
                    .into_iter()
                    .collect();
                for id in &ids {
                    let mut entry = json!({"link": name, "targetId": id});
                    if typed {
                        entry["targetType"] = json!("demo.Org");
                    }
                    array.push(entry);
                    let target_type = typed.then(|| "demo.Org".to_owned());
                    want.push(SeedLink {
                        link: name.clone(),
                        target_type,
                        target_id: id.clone(),
                    });
                }
                map.insert(
                    name.clone(),
                    if ids.len() == 1 {
                        json!(ids[0])
                    } else {
                        json!(ids)
                    },
                );
            }
            let parse = |links: Value| {
                let step = json!({"op": "seed", "type": "demo.Item", "id": "i1", "links": links});
                parse_step(
                    &RuntimeValue::from_json_text(step.to_string()).unwrap(),
                    Path::new("."),
                    "step",
                )
            };
            let forms = [Some(json!(array)), (!typed).then_some(Value::Object(map))];
            for links in forms.into_iter().flatten() {
                let ScenarioStep::Seed(step) = parse(links)? else {
                    panic!("seed")
                };
                assert_eq!(step.links, want);
            }
            assert!(parse(json!(names.len())).is_err());
            Ok(())
        });
    }
}
