//! Per-resource-type Cedar schema narrowing for O(P) strict policy admission.
//!
//! `cedar_policy::Validator::validate` typechecks every policy in a policy set
//! against every `(principal, action, resource)` request environment in the
//! schema (`O(P * E)`). Every policy lowered from `AccessIR` pins
//! `principal is Norn::Actor`, `action in [a_1, ..., a_k]`, and
//! `resource is R`, so every schema environment outside `(Norn::Actor, a_i, R)`
//! short-circuits to irrelevant. Narrowing the schema per `R` reduces strict
//! validation from `O(P * E)` to `O(P)` while remaining 100% equivalent; any
//! policy that produces a diagnostic is re-validated against the full schema
//! so reported diagnostics and suggestions are identical.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use cedar_policy::{Schema, SchemaFragment};
use norn_ir::canonical::{JsonValue, parse_json, serialize};

#[derive(Default)]
struct NamespaceDef {
    common_types: BTreeMap<String, JsonValue>,
    entity_types: BTreeMap<String, JsonValue>,
    actions: BTreeMap<String, JsonValue>,
}

/// Merged Cedar JSON schema index for constructing minimal per-resource schemas.
pub(crate) struct SchemaNarrower {
    namespaces: BTreeMap<String, NamespaceDef>,
}

impl SchemaNarrower {
    /// Merge `fragments` into a namespace table. Returns `None` if any action
    /// declares `memberOf` (action groups), or if any fragment cannot be
    /// converted to JSON, so callers fall back to full-schema validation.
    pub(crate) fn from_fragments(fragments: &[SchemaFragment]) -> Option<Self> {
        let mut namespaces: BTreeMap<String, NamespaceDef> = BTreeMap::new();
        for fragment in fragments {
            let text = fragment.to_json_string().ok()?;
            let JsonValue::Object(root) = parse_json(&text).ok()? else {
                return None;
            };
            for (ns_name, ns_val) in root {
                let JsonValue::Object(ns_obj) = ns_val else {
                    return None;
                };
                let entry = namespaces.entry(ns_name).or_default();
                if let Some(JsonValue::Object(common)) = ns_obj.get("commonTypes") {
                    for (name, def) in common {
                        entry.common_types.insert(name.clone(), def.clone());
                    }
                }
                if let Some(JsonValue::Object(entities)) = ns_obj.get("entityTypes") {
                    for (name, def) in entities {
                        entry.entity_types.insert(name.clone(), def.clone());
                    }
                }
                if let Some(JsonValue::Object(actions)) = ns_obj.get("actions") {
                    for (name, def) in actions {
                        if action_has_member_of(def) {
                            return None;
                        }
                        entry.actions.insert(name.clone(), def.clone());
                    }
                }
            }
        }
        Some(Self { namespaces })
    }

    /// Build a minimal `Schema` containing `Norn::Actor`, `Norn::Role`,
    /// `Norn::ScopeWitness`, `resource_type` (with transitive entity refs),
    /// all `commonTypes`, and only `actions` narrowed to `resource_type`.
    pub(crate) fn narrow_schema(
        &self,
        resource_type: &str,
        actions: &BTreeSet<&str>,
    ) -> Option<Schema> {
        let mut included_entities: BTreeSet<(String, String)> = BTreeSet::new();
        let mut queue: VecDeque<(String, String)> = VecDeque::new();

        for (ns, local) in [
            ("Norn", "Actor"),
            ("Norn", "Role"),
            ("Norn", "ScopeWitness"),
        ] {
            enqueue_entity(
                &self.namespaces,
                ns,
                local,
                &mut included_entities,
                &mut queue,
            );
        }
        if let Some((ns, local)) = split_cedar_name(resource_type) {
            enqueue_entity(
                &self.namespaces,
                ns,
                local,
                &mut included_entities,
                &mut queue,
            );
        }

        let mut narrowed_actions: BTreeMap<String, JsonValue> = BTreeMap::new();
        if let Some(norn_ns) = self.namespaces.get("Norn") {
            for &action_id in actions {
                if let Some(action_def) = norn_ns.actions.get(action_id) {
                    let narrowed = narrow_action_def(action_def, "Norn", resource_type);
                    collect_referenced_entities(
                        &self.namespaces,
                        "Norn",
                        &narrowed,
                        &mut included_entities,
                        &mut queue,
                    );
                    narrowed_actions.insert(action_id.to_owned(), narrowed);
                }
            }
        }

        for (ns_name, ns_def) in &self.namespaces {
            for def in ns_def.common_types.values() {
                collect_referenced_entities(
                    &self.namespaces,
                    ns_name,
                    def,
                    &mut included_entities,
                    &mut queue,
                );
            }
        }

        while let Some((ns_name, local)) = queue.pop_front() {
            if let Some(def) = self
                .namespaces
                .get(&ns_name)
                .and_then(|ns| ns.entity_types.get(&local))
            {
                collect_referenced_entities(
                    &self.namespaces,
                    &ns_name,
                    def,
                    &mut included_entities,
                    &mut queue,
                );
            }
        }

        let mut out_namespaces: BTreeMap<String, JsonValue> = BTreeMap::new();
        for (ns_name, ns_def) in &self.namespaces {
            let mut entities = BTreeMap::new();
            for (ent_ns, ent_local) in &included_entities {
                if ent_ns == ns_name
                    && let Some(def) = ns_def.entity_types.get(ent_local)
                {
                    entities.insert(ent_local.clone(), def.clone());
                }
            }
            let ns_actions = if ns_name == "Norn" {
                narrowed_actions.clone()
            } else {
                BTreeMap::new()
            };
            if ns_def.common_types.is_empty() && entities.is_empty() && ns_actions.is_empty() {
                continue;
            }
            let mut ns_obj = BTreeMap::new();
            if !ns_def.common_types.is_empty() {
                ns_obj.insert(
                    "commonTypes".to_owned(),
                    JsonValue::Object(ns_def.common_types.clone()),
                );
            }
            ns_obj.insert("entityTypes".to_owned(), JsonValue::Object(entities));
            ns_obj.insert("actions".to_owned(), JsonValue::Object(ns_actions));
            out_namespaces.insert(ns_name.clone(), JsonValue::Object(ns_obj));
        }

        let bytes = serialize(&JsonValue::Object(out_namespaces)).ok()?;
        let json = String::from_utf8(bytes).ok()?;
        Schema::from_json_str(&json).ok()
    }
}

fn action_has_member_of(def: &JsonValue) -> bool {
    let JsonValue::Object(obj) = def else {
        return false;
    };
    matches!(obj.get("memberOf"), Some(JsonValue::Array(items)) if !items.is_empty())
}

fn split_cedar_name(name: &str) -> Option<(&str, &str)> {
    match name.rsplit_once("::") {
        Some((ns, local)) => Some((ns, local)),
        None if !name.is_empty() => Some(("", name)),
        None => None,
    }
}

fn qualify_type_name(current_ns: &str, name: &str) -> String {
    if name.contains("::") || current_ns.is_empty() {
        name.to_owned()
    } else {
        format!("{current_ns}::{name}")
    }
}

fn enqueue_entity(
    namespaces: &BTreeMap<String, NamespaceDef>,
    ns: &str,
    local: &str,
    included: &mut BTreeSet<(String, String)>,
    queue: &mut VecDeque<(String, String)>,
) {
    if namespaces
        .get(ns)
        .is_some_and(|def| def.entity_types.contains_key(local))
    {
        let key = (ns.to_owned(), local.to_owned());
        if included.insert(key.clone()) {
            queue.push_back(key);
        }
    }
}

fn resolve_and_enqueue(
    namespaces: &BTreeMap<String, NamespaceDef>,
    current_ns: &str,
    name: &str,
    included: &mut BTreeSet<(String, String)>,
    queue: &mut VecDeque<(String, String)>,
) {
    if let Some((ns, local)) = name.rsplit_once("::") {
        enqueue_entity(namespaces, ns, local, included, queue);
    } else {
        enqueue_entity(namespaces, current_ns, name, included, queue);
        if !current_ns.is_empty() {
            enqueue_entity(namespaces, "", name, included, queue);
        }
    }
}

fn narrow_action_def(def: &JsonValue, action_ns: &str, resource_type: &str) -> JsonValue {
    let JsonValue::Object(mut obj) = def.clone() else {
        return def.clone();
    };
    if let Some(JsonValue::Object(applies_to)) = obj.get_mut("appliesTo")
        && let Some(JsonValue::Array(resources)) = applies_to.get_mut("resourceTypes")
    {
        resources.retain(|item| {
            matches!(item, JsonValue::String(name) if qualify_type_name(action_ns, name) == resource_type)
        });
    }
    JsonValue::Object(obj)
}

fn is_builtin_cedar_type(name: &str) -> bool {
    matches!(
        name,
        "String" | "Long" | "Bool" | "Record" | "Set" | "Entity" | "Extension" | "EntityOrCommon"
    )
}

fn collect_referenced_entities(
    namespaces: &BTreeMap<String, NamespaceDef>,
    current_ns: &str,
    value: &JsonValue,
    included: &mut BTreeSet<(String, String)>,
    queue: &mut VecDeque<(String, String)>,
) {
    match value {
        JsonValue::Object(map) => {
            if let Some(JsonValue::Array(members)) = map.get("memberOfTypes") {
                for item in members {
                    if let JsonValue::String(name) = item {
                        resolve_and_enqueue(namespaces, current_ns, name, included, queue);
                    }
                }
            }
            if let Some(JsonValue::Array(types)) = map.get("principalTypes") {
                for item in types {
                    if let JsonValue::String(name) = item {
                        resolve_and_enqueue(namespaces, current_ns, name, included, queue);
                    }
                }
            }
            if let Some(JsonValue::Array(types)) = map.get("resourceTypes") {
                for item in types {
                    if let JsonValue::String(name) = item {
                        resolve_and_enqueue(namespaces, current_ns, name, included, queue);
                    }
                }
            }
            if let Some(JsonValue::String(ty)) = map.get("type") {
                if matches!(ty.as_str(), "Entity" | "EntityOrCommon") {
                    if let Some(JsonValue::String(name)) = map.get("name") {
                        resolve_and_enqueue(namespaces, current_ns, name, included, queue);
                    }
                } else if !is_builtin_cedar_type(ty) {
                    resolve_and_enqueue(namespaces, current_ns, ty, included, queue);
                }
            }
            for child in map.values() {
                collect_referenced_entities(namespaces, current_ns, child, included, queue);
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                collect_referenced_entities(namespaces, current_ns, item, included, queue);
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
    }
}
