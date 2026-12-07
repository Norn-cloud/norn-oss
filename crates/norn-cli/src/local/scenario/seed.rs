//! Declarative `seed` scenario step: seeds declared objects (such as foundation
//! `org.OrgUnit`, `gov.Consent`, and `core.TaxonomyTerm` records) through the
//! cell's real governed admission and action execution gates.

use std::collections::{BTreeMap, BTreeSet};

use norn_api::actions::ActionQuery;
use norn_api::local_cell::{LocalActor, ScenarioCell};
use norn_api::routes::DefinitionsQuery;
use norn_ir::{
    EntityRoot, InterfaceDef, ObjectTypeDef, ObjectTypeExtension, Property, PropertyOrigin,
    PropertyType, PropertyTypeDef, PropertyUpdatePolicy, RuntimeObject, RuntimeValue,
};
use serde::Deserialize;
use serde_json::{Map, Value, json, value::RawValue};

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
const MAX_LINEAGE_DEPTH: usize = 32;
const MAX_REF_DEPTH: usize = 16;

/// One typed link attached atomically when seeding an object.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SeedLink {
    pub(crate) link: String,
    pub(crate) target_type: String,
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
    pub(crate) links: Vec<(String, String)>,
}

impl SeedStep {
    pub(crate) fn target_key(&self) -> SeedTargetKey {
        SeedTargetKey {
            object_type: self.object_type.clone(),
            id_field: self.id_field.clone(),
            links: self
                .links
                .iter()
                .map(|link| (link.link.clone(), link.target_type.clone()))
                .collect(),
        }
    }
}

/// Collect the deduplicated set of seed target shapes referenced by `steps`.
pub(crate) fn collect_seed_targets(steps: &[ScenarioStep]) -> Vec<SeedTargetKey> {
    steps
        .iter()
        .filter_map(|step| match step {
            ScenarioStep::Seed(seed) => Some(seed.target_key()),
            _ => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Deterministic action id for a synthesized seed target shape.
pub(crate) fn seed_action_id(key: &SeedTargetKey) -> String {
    let encoded = serde_json::to_string(key).unwrap_or_default();
    let digest = sha256_hex(encoded.as_bytes());
    let suffix = digest.get(..12).unwrap_or(&digest);
    format!("{SEED_NAMESPACE}.s_{suffix}")
}

#[derive(Default)]
struct EntityIndex {
    object_types: BTreeMap<String, (String, String, ObjectTypeDef)>,
    interfaces: BTreeMap<String, InterfaceDef>,
    extensions: BTreeMap<String, Vec<ObjectTypeExtension>>,
    property_types: BTreeMap<String, PropertyTypeDef>,
}

#[derive(Deserialize)]
struct RawEntityEnvelope<'a> {
    #[serde(rename = "artifactId")]
    artifact_id: String,
    version: String,
    kind: &'a str,
    #[serde(borrow)]
    payload: &'a RawValue,
}

impl EntityIndex {
    fn from_raw_artifacts<'a>(artifacts: impl IntoIterator<Item = &'a Box<RawValue>>) -> Self {
        let mut index = Self::default();
        for raw in artifacts {
            let Ok(env) = serde_json::from_str::<RawEntityEnvelope<'_>>(raw.get()) else {
                continue;
            };
            if env.kind != "entity" {
                continue;
            }
            let Ok(root) = serde_json::from_str::<EntityRoot>(env.payload.get()) else {
                continue;
            };
            match root {
                EntityRoot::V2(obj) => {
                    index.object_types.insert(
                        obj.object_type.name.0.clone(),
                        (env.artifact_id, env.version, obj.object_type),
                    );
                }
                EntityRoot::V2Interface(iface) => {
                    index
                        .interfaces
                        .insert(iface.interface.name.0.clone(), iface.interface);
                }
                EntityRoot::V2Extension(ext) => {
                    index
                        .extensions
                        .entry(ext.object_type_extension.target.0.clone())
                        .or_default()
                        .push(ext.object_type_extension);
                }
                EntityRoot::V2PropertyTypes(catalog) => {
                    for pt in catalog.property_types {
                        index.property_types.insert(pt.name.0.clone(), pt);
                    }
                }
                EntityRoot::V2Markings(_) | EntityRoot::V1(_) => {}
            }
        }
        index
    }

    fn effective_target(&self, object_type: &str) -> Option<EffectiveTarget> {
        let (artifact_id, version, leaf) = self.object_types.get(object_type)?;
        let mut lineage = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cursor = Some(leaf);
        for _ in 0..MAX_LINEAGE_DEPTH {
            let Some(current) = cursor else {
                break;
            };
            if !seen.insert(current.name.0.clone()) {
                break;
            }
            lineage.push(current);
            cursor = current.extends.as_ref().and_then(|parent| {
                self.object_types
                    .get(parent.as_str())
                    .map(|(_, _, def)| def)
            });
        }
        lineage.reverse();

        let mut immutable = false;
        let mut properties: BTreeMap<String, Property> = BTreeMap::new();
        let mut lifecycle_props: BTreeSet<String> = BTreeSet::new();
        let mut primary_key_field: Option<String> = None;
        let mut fallback_key_field: Option<String> = None;

        for ancestor in &lineage {
            immutable |= ancestor.immutable;
            for iface_name in &ancestor.implements {
                if let Some(iface) = self.interfaces.get(iface_name.as_str()) {
                    let owners = iface.contract_owners(|name| self.interfaces.get(name.as_str()));
                    for owner in owners {
                        for lc in &owner.lifecycles {
                            lifecycle_props.insert(lc.property.0.clone());
                        }
                        for prop in &owner.properties {
                            properties
                                .entry(prop.id.0.clone())
                                .or_insert_with(|| Property {
                                    protected: false,
                                    origin: None,
                                    immutable_after_create: PropertyUpdatePolicy::default(),
                                    id: prop.id.clone(),
                                    description: prop.description.clone(),
                                    property_type: prop.property_type.clone(),
                                    constraints: prop.constraints.clone(),
                                    default: None,
                                    markings: prop.markings.clone(),
                                    computed: None,
                                    currency_field: None,
                                    semantic_unit: None,
                                });
                        }
                    }
                }
            }
            for lc in &ancestor.lifecycles {
                lifecycle_props.insert(lc.property.0.clone());
            }
            for prop in &ancestor.properties {
                properties.insert(prop.id.0.clone(), prop.clone());
            }
            for key in &ancestor.identity {
                if key.properties.len() == 1
                    && let Some(first) = key.properties.first()
                {
                    if key.name.as_str() == "primary" {
                        primary_key_field = Some(first.0.clone());
                    } else if fallback_key_field.is_none() {
                        fallback_key_field = Some(first.0.clone());
                    }
                }
            }
        }

        for ancestor in &lineage {
            if let Some(exts) = self.extensions.get(ancestor.name.as_str()) {
                for ext in exts {
                    for prop in &ext.properties {
                        properties.insert(prop.id.0.clone(), prop.clone());
                    }
                }
            }
        }

        Some(EffectiveTarget {
            entity_artifact_id: artifact_id.clone(),
            entity_version: version.clone(),
            immutable,
            properties,
            lifecycle_props,
            default_id_field: primary_key_field
                .or(fallback_key_field)
                .unwrap_or_else(|| "id".to_owned()),
        })
    }

    fn property_schema(&self, prop: &Property) -> Value {
        let mut nullable = prop.constraints.nullable;
        let mut current = &prop.property_type;
        for _ in 0..MAX_REF_DEPTH {
            let PropertyType::Ref { name, .. } = current else {
                break;
            };
            if let Some(def) = self.property_types.get(name.as_str()) {
                nullable |= def.constraints.nullable;
                current = &def.property_type;
            } else {
                break;
            }
        }
        let type_val = |kind: &str| {
            if nullable {
                json!([kind, "null"])
            } else {
                Value::String(kind.to_owned())
            }
        };
        match current {
            PropertyType::Text { .. }
            | PropertyType::Timestamp { .. }
            | PropertyType::Date {}
            | PropertyType::Duration {} => json!({ "type": type_val("string") }),
            PropertyType::Integer { .. } => json!({ "type": type_val("integer") }),
            PropertyType::Boolean {} => json!({ "type": type_val("boolean") }),
            PropertyType::Enum { values } => {
                let enum_vals: Vec<Value> = values
                    .iter()
                    .map(|v| Value::String(v.value.clone()))
                    .collect();
                json!({ "type": type_val("string"), "enum": enum_vals })
            }
            PropertyType::Decimal { .. } => {
                let mut map = Map::new();
                map.insert("type".to_owned(), type_val("number"));
                if let Ok(norn_type) = serde_json::to_value(current) {
                    map.insert("nornType".to_owned(), norn_type);
                }
                Value::Object(map)
            }
            PropertyType::Ref { name, .. } => {
                if matches!(name.as_str(), "core.quantity" | "core.money_amount") {
                    json!({
                        "type": type_val("number"),
                        "nornType": { "kind": "decimal", "scale": 6 }
                    })
                } else {
                    json!({ "type": type_val("string") })
                }
            }
            PropertyType::DecimalBinding { .. } => json!({ "type": type_val("number") }),
            PropertyType::Record { .. } | PropertyType::JsonExt { .. } => json!({
                "type": ["null", "boolean", "number", "string", "array", "object"]
            }),
        }
    }
}

struct EffectiveTarget {
    entity_artifact_id: String,
    entity_version: String,
    immutable: bool,
    properties: BTreeMap<String, Property>,
    lifecycle_props: BTreeSet<String>,
    default_id_field: String,
}

fn has_key<T: Ord + std::borrow::Borrow<str>>(set: &BTreeSet<T>, key: &str) -> bool {
    set.contains(key)
}

/// Synthesize governed upsert actions and a dedicated `norn_seed` access policy
/// for all `targets` whose `ObjectType` exists in `base_artifacts` or `app_artifacts`.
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
    let mut actions_by_type: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut slice_types: BTreeSet<String> = BTreeSet::new();

    for key in targets {
        let Some(effective) = index.effective_target(&key.object_type) else {
            continue;
        };
        let action_id = seed_action_id(key);
        let id_field = key
            .id_field
            .clone()
            .unwrap_or_else(|| effective.default_id_field.clone());

        let mut input_props = Map::new();
        for (prop_id, prop) in &effective.properties {
            if has_key(&effective.lifecycle_props, prop_id)
                || prop.computed.is_some()
                || prop.protected
                || matches!(
                    prop.origin,
                    Some(
                        PropertyOrigin::Actor
                            | PropertyOrigin::Receipt
                            | PropertyOrigin::Derived
                            | PropertyOrigin::Clock
                            | PropertyOrigin::Default
                    )
                )
            {
                continue;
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
        for (idx, (link_name, target_type)) in key.links.iter().enumerate() {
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
        }

        let mut effect = json!({
            "kind": "upsert_input_object",
            "objectKind": key.object_type,
            "objectIdField": id_field,
            "entityArtifactId": effective.entity_artifact_id,
            "entityArtifactVersion": effective.entity_version,
        });
        let writes = if effective.immutable {
            if let Some(obj) = effect.as_object_mut() {
                obj.insert("writeMode".to_owned(), json!({ "kind": "create_only" }));
            }
            vec![json!({ "entityKind": key.object_type, "change": "created" })]
        } else {
            vec![
                json!({ "entityKind": key.object_type, "change": "created" }),
                json!({ "entityKind": key.object_type, "change": "modified" }),
            ]
        };

        let mut output_props = Map::new();
        output_props.insert(id_field.clone(), id_schema);

        let mut payload = json!({
            "actionId": action_id,
            "title": format!("Seed {}", key.object_type),
            "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true,
            "ledgered": true,
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": required,
                "properties": input_props,
            },
            "outputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": [id_field],
                "properties": output_props,
            },
            "writes": writes,
            "effectProgram": effect,
            "access": {
                "artifactId": SEED_POLICY_ARTIFACT_ID,
                "version": SEED_VERSION,
            },
        });
        if let Some(obj) = payload.as_object_mut() {
            if !slice.is_empty() {
                obj.insert("slice".to_owned(), Value::Array(slice));
            }
            if !create_links.is_empty() {
                obj.insert("createLinks".to_owned(), Value::Array(create_links));
            }
        }

        let mut dep_keys: BTreeSet<(String, String, &str)> = BTreeSet::new();
        dep_keys.insert((
            effective.entity_artifact_id.clone(),
            effective.entity_version,
            "entity",
        ));
        for (_, target_type) in &key.links {
            if let Some((art_id, ver, _)) = index.object_types.get(target_type.as_str()) {
                dep_keys.insert((art_id.clone(), ver.clone(), "entity"));
            }
        }
        let dependencies: Vec<Value> = dep_keys
            .into_iter()
            .map(|(artifact_id, version, kind)| {
                json!({
                    "artifactId": artifact_id,
                    "version": version,
                    "kind": kind,
                    "required": true,
                })
            })
            .collect();

        let envelope = json!({
            "irVersion": "0.1",
            "artifactId": format!("{action_id}.action"),
            "kind": "action",
            "namespace": SEED_NAMESPACE,
            "name": format!("Seed {}", key.object_type),
            "version": SEED_VERSION,
            "lifecycle": "draft",
            "scope": { "orgId": org, "environmentId": env },
            "dependencies": dependencies,
            "provenance": { "source": "system" },
            "payload": payload,
        });
        actions.push(to_raw_value(&envelope)?);
        actions_by_type
            .entry(key.object_type.clone())
            .or_default()
            .push(action_id);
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

/// Execute one `"op": "seed"` step through the cell's governed action gate.
pub(super) fn run_seed_step(
    cell: &ScenarioCell,
    scenario: &Scenario,
    step: &SeedStep,
    step_idx: usize,
) -> Result<Result<(), String>, String> {
    let sq = step_scope_query(scenario, &step.scope);
    let key = step.target_key();
    let action_id = seed_action_id(&key);
    let id_field = match prepare_seed_call(cell, scenario, &sq, step, &action_id) {
        Ok(field) => field,
        Err(refusal) => return Ok(check_action_result(Err(refusal), &step.expect)),
    };
    let input = build_seed_input(step, &id_field)?;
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
    let outcome = cell.call_action(&query, Some(&actor), &action_id, &body);
    Ok(check_action_result(outcome, &step.expect))
}

fn prepare_seed_call(
    cell: &ScenarioCell,
    scenario: &Scenario,
    sq: &norn_api::scope::ScopeQuery,
    step: &SeedStep,
    action_id: &str,
) -> Result<String, norn_api::refusal::Refusal> {
    let owner = LocalActor::owner(SEED_OWNER_ACTOR);
    let defs_query = DefinitionsQuery {
        org_id: sq.org_id.clone(),
        environment_id: sq.environment_id.clone(),
        version: None,
    };
    let defs = cell.get_defs(&defs_query, Some(&owner))?;
    let expected_artifact_id = format!("{action_id}.action");
    let mut installed = false;
    let index = EntityIndex::from_raw_artifacts(defs.artifacts.iter());
    let id_field = step.id_field.clone().unwrap_or_else(|| {
        index
            .effective_target(&step.object_type)
            .map_or_else(|| "id".to_owned(), |target| target.default_id_field)
    });
    for raw in &defs.artifacts {
        if serde_json::from_str::<Value>(raw.get())
            .ok()
            .and_then(|v| {
                v.get("artifactId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .as_deref()
            == Some(expected_artifact_id.as_str())
        {
            installed = true;
            break;
        }
    }
    if installed {
        return Ok(id_field);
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
    )
    .map_err(norn_api::refusal::Refusal::host)?;
    if !synthesized.is_empty() {
        app_artifacts.extend(synthesized);
        let body = encode_definitions_change_body(&app_artifacts, Some(defs.version));
        cell.apply_definitions(sq, Some(&owner), &body)?;
    }
    Ok(id_field)
}

fn build_seed_input(step: &SeedStep, id_field: &str) -> Result<RuntimeValue, String> {
    let mut input = step.values.clone();
    if let Some(id) = &step.id {
        if let Some(existing) = input.get(id_field) {
            if existing.as_str() != Some(id.as_str()) {
                return Err(format!(
                    "seed step specifies id `{id}` which conflicts with values.{id_field}"
                ));
            }
        } else {
            input.insert(id_field.to_owned(), RuntimeValue::String(id.clone()));
        }
    } else if !input.contains_key(id_field) {
        return Err(format!(
            "seed step for `{}` requires `id` or `values.{id_field}`",
            step.object_type
        ));
    }
    for (idx, link) in step.links.iter().enumerate() {
        input.insert(
            format!("norn_seed_link_{idx}"),
            RuntimeValue::String(link.target_id.clone()),
        );
    }
    Ok(RuntimeValue::Object(input))
}
